import Foundation
import RivuletControl

/// A kernel at work: lines and connections that keep coming, for what a list does meanwhile.
extension SampleKernel {
    /// Lines a kernel kept before the page looked, enough for a few pages of them.
    private static let kept = 1_400

    /// From now on `lines` come to the log each second, over a long log, and a connection opens
    /// each second while an older one ends.
    public func keepBusy(lines: Int, now: Date = Date()) {
        let nowMs = UInt64(now.timeIntervalSince1970 * 1000)
        let past = (0..<Self.kept).map { Self.line(UInt64($0 + 1), at: nowMs - UInt64(Self.kept - $0) * 400) }
        respond(Methods.logsRead.name, with: LogList(capacity: 5_000, entries: past, level: .info))
        // Some opened a while ago, as many as fill a few screens.
        let first: UInt64 = 2_000, open = 20, ended = 60
        let flows = (0..<(open + ended)).map { Self.flow(first + UInt64($0), at: nowMs - UInt64(open + ended - $0) * 2_000) }
        respond(Methods.flowsList.name, with: FlowList(flows: Array(flows.suffix(open)), total: UInt64(open)))
        respond("flows.list.closed", with: FlowList(flows: flows.prefix(ended).map { Self.ended($0, at: $0.startedMs + 1_500) }, total: UInt64(ended)))
        respond("flows.list.rejected", with: FlowList(flows: [], total: 0))
        Task { [weak self] in
            var seq = UInt64(Self.kept), beat = 0
            while let self {
                beat += 1
                let at = UInt64(Date().timeIntervalSince1970 * 1000)
                for _ in 0..<max(1, lines / 10) where lines >= 10 || beat % (10 / max(1, lines)) == 0 {
                    seq += 1
                    self.log(Self.line(seq, at: at))
                }
                if beat % 10 == 0 {
                    let i = UInt64(beat / 10)
                    self.open(Self.flow(first + UInt64(open + ended) + i, at: at), ending: first + UInt64(ended) + i - 1, at: at)
                }
                try? await Task.sleep(for: .milliseconds(100))
            }
        }
    }

    private func log(_ entry: LogEntry) {
        if var list = response(Methods.logsRead.name, as: LogList.self) {
            list.entries.append(entry)
            respond(Methods.logsRead.name, with: list)
        }
        push(.log(entry))
    }

    private func open(_ flow: Flow, ending old: UInt64, at now: UInt64) {
        var open = response(Methods.flowsList.name, as: FlowList.self)?.flows ?? []
        var closed = response("flows.list.closed", as: FlowList.self)?.flows ?? []
        push(.flowOpened(flow))
        if let i = open.firstIndex(where: { $0.id == old }) {
            let done = Self.ended(open.remove(at: i), at: now)
            closed.insert(done, at: 0)
            push(.flowClosed(FlowEnd(
                domain: done.domain, downloadedBytes: done.downloadedBytes, id: done.id, networkId: done.networkId, reason: .completed,
                registrableDomain: done.registrableDomain, route: done.route, uploadedBytes: done.uploadedBytes)))
        }
        open.append(flow)
        respond(Methods.flowsList.name, with: FlowList(flows: open, total: UInt64(open.count)))
        respond("flows.list.closed", with: FlowList(flows: closed, total: UInt64(closed.count)))
        let moves = open.suffix(4).map { f in
            FlowTraffic(downloadRate: 40_000 * (1 + (f.id + now / 1_000) % 9), downloadedBytes: f.downloadedBytes + now % 1_000_000, id: f.id, uploadRate: 900, uploadedBytes: f.uploadedBytes)
        }
        push(.traffic(TrafficSample(flows: moves, point: TrafficPoint(
            downloadedBytes: moves.reduce(0) { $0 + $1.downloadRate }, intervalMs: 1_000, timeMs: now / 1_000 * 1_000, uploadedBytes: 3_600))))
    }

    /// The n-th line. No two after one another are the same, and they are of one to three lines.
    private static func line(_ n: UInt64, at ms: UInt64) -> LogEntry {
        let host = "s\(n).example.com"
        let (level, message, event): (LogLevel, String, (String, String)?) = switch n % 7 {
        case 0: (.info, "selector proxy selects node-\(n)", ("selector_changed", #"{"group":"proxy","member":"node-\#(n)"}"#))
        case 3 where n % 5 == 0:
            (.error, "us-naive: \(host):443: timeout", ("component_error", #"{"name":"us-naive","category":"timeout","message":"timeout","target":"\#(host):443"}"#))
        case 5: (.info, "line \(n): a plain line of the kernel's that names \(host) and \(String(repeating: "goes on for a while, ", count: Int(n % 4) * 2))then ends", nil)
        case 2: (.warn, "line \(n): keeping the current certificate of \(host)", nil)
        default: (.info, "line \(n): \(host) answered", nil)
        }
        let decoded = event.flatMap { try? JSONDecoder().decode(Event.self, from: Data(#"{"kind":"\#($0.0)","data":\#($0.1)}"#.utf8)) }
        return LogEntry(event: decoded, level: level, message: message, seq: n, timeMs: ms)
    }

    private static func flow(_ id: UInt64, at ms: UInt64) -> Flow {
        let site = "site\(id).example"
        return Flow(
            destination: "203.0.113.\(id % 200):443", domain: "www." + site, domainSource: .request, downloadRate: 0, downloadedBytes: 24_000,
            generation: 52, id: id, inbound: "tun-in", network: .tcp, networkId: homeNetwork.id, registrableDomain: site,
            route: RouteSummary(outbound: "tokyo-naive", reason: "rule 3 (example sites)", selectors: [SelectorChoice(group: "proxy", member: "tokyo-naive")]),
            source: "127.0.0.1:\(40_000 + id % 20_000)", startedMs: ms, state: .established, timing: reused(node: 75, site: 20), uploadRate: 0, uploadedBytes: 6_000)
    }

    private static func ended(_ flow: Flow, at ms: UInt64) -> Flow {
        var flow = flow
        flow.endedMs = ms
        flow.state = .closed
        flow.end = FlowEndInfo(code: endCode(.completed), params: endParams(.completed), reason: .completed)
        return flow
    }
}
