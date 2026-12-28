import RivuletControl

/// Evidence from the current session. A started tunnel, a kernel probe or a
/// route decision without returned bytes is not an application response.
public enum FirstConnection {
    public static func read(_ connection: any KernelConnection, since: UInt64, target: String? = nil) async -> Flow? {
        for scope in [FlowScope.active, .closed] {
            guard !Task.isCancelled else { return nil }
            let query = FlowPage(
                limit: 100, scope: scope, sinceMs: scope == .closed ? since : nil,
                sort: scope == .active ? .rate : nil)
            if let list = try? await connection.call(Methods.flowsList, query),
                let flow = observed(list.flows, since: since, target: target), !Task.isCancelled
            {
                return flow
            }
        }
        return nil
    }

    static func observed(_ flows: [Flow], since: UInt64, target: String? = nil) -> Flow? {
        func matches(_ flow: Flow) -> Bool {
            guard let target else { return true }
            let wanted = HostPort.split(target)
            let actual = HostPort.split(flow.destination)
            return wanted.port == actual.port &&
                (actual.host.caseInsensitiveCompare(wanted.host) == .orderedSame ||
                 flow.domain?.caseInsensitiveCompare(wanted.host) == .orderedSame)
        }
        return flows.filter {
            $0.startedMs >= since && $0.route.kernel == nil && !$0.inbound.isEmpty
                && !$0.route.outbound.isEmpty && $0.downloadedBytes > 0
                && ($0.state == .established || $0.state == .closed) && matches($0)
        }.max { $0.startedMs < $1.startedMs }
    }
}
