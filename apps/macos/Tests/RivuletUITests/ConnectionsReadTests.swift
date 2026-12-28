import Foundation
import RivuletControl
import Testing

@testable import RivuletKit
@testable import RivuletUI

/// The connections store's reads: what a capped read left out is counted.
@Suite struct ConnectionsReadTests {
    func flow(
        _ id: UInt64 = 1, destination: String = "203.0.113.4:443", domain: String? = "www.example.com", outbound: String = "tokyo-naive",
        selectors: [SelectorChoice] = [SelectorChoice(group: "proxy", member: "tokyo-naive")]
    ) -> Flow {
        Flow(
            app: "com.apple.Safari", destination: destination, domain: domain, domainSource: domain == nil ? nil : .fakeip, generation: 52,
            id: id, inbound: "tun-in", network: .tcp, process: "com.apple.WebKit.Networking", registrableDomain: domain == nil ? nil : "example.com",
            route: RouteSummary(factKeys: ["groups.proxy.selected"], outbound: outbound, reason: "rule 3 (sites)", selectors: selectors),
            source: "172.19.0.1:51000", startedMs: 1_000_000)
    }

    @Test @MainActor func truncatedReadsAreCounted() async {
        let kernel = SampleKernel()
        let now = UInt64(Date().timeIntervalSince1970 * 1000)
        var closed = flow(7)
        closed.state = .closed
        closed.endedMs = now - 1000
        kernel.respond(Methods.flowsList.name, with: FlowList(flows: [flow(1)], total: 1))
        kernel.respond("flows.list.closed", with: FlowList(flows: [closed], total: 65))
        kernel.respond("flows.list.rejected", with: FlowList(flows: [], total: 0))
        let model = ConnectionsModel(store: KernelStore(connection: kernel))
        await model.load()
        #expect(model.loaded && model.unavailable == nil && model.omitted == 64)
    }

    private static func flow(_ id: UInt64, endedMs: UInt64? = nil) -> Flow {
        var flow = ConnectionsReadTests().flow(id)
        flow.state = endedMs == nil ? .established : .closed
        flow.endedMs = endedMs
        flow.startedMs = (endedMs ?? 10_000) - 5_000
        return flow
    }

    /// Only the active list fails: the ended and refused ones still show.
    @Test @MainActor func whatWasReadShowsWhenTheActiveListFails() async {
        let kernel = SampleKernel()
        let now = UInt64(Date().timeIntervalSince1970 * 1000)
        kernel.respond(Methods.flowsList.name, with: "unavailable")
        kernel.respond("flows.list.closed", with: FlowList(flows: [Self.flow(7, endedMs: now - 1000)], total: 1))
        let model = ConnectionsModel(store: KernelStore(connection: kernel))
        await model.load()
        #expect(model.loaded)
        #expect(model.rows.map(\.id).contains(7))
        #expect(model.unavailable?.contains("活动连接") == true)
    }
}
