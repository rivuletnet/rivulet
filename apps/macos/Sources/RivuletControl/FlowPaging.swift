import Foundation

extension KernelConnection {
    /// Reads up to `page.limit` flows of `flows.list` in pages of at most `step`, so no
    /// one reply outgrows the kernel's message limit (1 MiB: about 1300 flows of today's
    /// size). A page whose reply still does not fit is asked again at half the size.
    ///
    /// Pages are read one after another while the kernel's list moves. Newer closed flows
    /// push older ones down, so a flow may come twice; it is kept once. An active flow
    /// that closes between pages may be missed; it is then among the closed ones.
    public func flows(_ page: FlowPage, step: UInt32 = 500) async throws -> FlowList {
        var seen = Set<FlowRecord>()
        var flows: [Flow] = []
        var total: UInt64?
        var offset = page.offset
        var step = max(step, 1)
        while flows.count < Int(page.limit) {
            var next = page
            next.offset = offset
            next.limit = min(step, page.limit - UInt32(flows.count))
            let list: FlowList
            do {
                list = try await call(Methods.flowsList, next)
            } catch let error as RpcError where error.code == ErrorCode.messageTooLarge && step > 1 {
                step /= 2
                continue
            }
            total = total ?? list.total
            for f in list.flows where seen.insert(FlowRecord(f)).inserted { flows.append(f) }
            offset += UInt64(list.flows.count)
            if list.flows.count < Int(next.limit) { break }
        }
        return FlowList(flows: flows, total: total ?? 0)
    }
}

/// Kernel commands take an active ID. Paged evidence also spans restarts,
/// networks and individual datagram refusals sharing a session ID. The way out is
/// no part of it: a datagram session opens before it has one.
public struct FlowRecord: Hashable, Sendable {
    package let id: UInt64
    package let generation: UInt64
    package let started: UInt64
    package let network: String?
    let inbound: String
    let destination: String
    let source: String
    let transport: Network
    let refusal: String?
    let refusedHost: String?
    package var rejected: Bool { refusal != nil }
    package private(set) var ended: UInt64?

    package init(id: UInt64, generation: UInt64, started: UInt64, network: String?,
                 inbound: String, destination: String, source: String, transport: Network,
                 refusal: String?, domain: String?, ended: UInt64?) {
        self.id = id
        self.generation = generation
        self.started = started
        self.network = network
        self.inbound = inbound
        self.destination = destination
        self.source = source
        self.transport = transport
        self.refusal = refusal
        refusedHost = refusal == nil ? nil : domain
        self.ended = ended
    }

    package init(_ f: Flow) {
        self.init(id: f.id, generation: f.generation, started: f.startedMs, network: f.networkId,
                  inbound: f.inbound, destination: f.destination,
                  source: f.source, transport: f.network, refusal: f.rejection?.reason ?? (f.state == .rejected ? f.route.reason : nil),
                  domain: f.domain, ended: f.endedMs)
    }

    /// The rest seldom tells two apart, and long lists are looked up by this.
    public func hash(into hasher: inout Hasher) {
        hasher.combine(id)
        hasher.combine(started)
    }

    /// Only an opening and its own close share a row. Refusals stand alone.
    package var active: Self {
        var copy = self
        if !rejected { copy.ended = nil }
        return copy
    }
}
