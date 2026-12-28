import Foundation
import RivuletControl
import Testing

@testable import RivuletKit
@testable import RivuletUI

@Suite struct ConnectionListTests {
    func row(
        _ id: UInt64, kind: FlowRow.Kind = .active, rate: UInt64 = 0, started: UInt64 = 0, ended: UInt64? = nil, outbound: String = "tokyo-naive",
        service: String? = nil, failure: String? = nil
    ) -> FlowRow {
        var r = FlowRow(
            flow: Flow(
                destination: "192.0.2.\(id):443", domain: "h\(id).example.com", generation: 1, id: id, inbound: "in", network: .tcp,
                route: RouteSummary(outbound: outbound, reason: "final", selectors: [SelectorChoice(group: "proxy", member: outbound)]),
                service: service, source: "s"))
        r.kind = kind
        r.downRate = rate
        r.startedMs = started
        r.endedMs = ended
        r.failure = failure
        return r
    }

    @Test func activeByRateThenFinishedByEnd() {
        let rows = [
            row(1, kind: .ended, ended: 50), row(2, rate: 10, started: 1), row(3, started: 5), row(4, rate: 900, started: 2),
            row(5, kind: .rejected, ended: 80), row(6, started: 9),
        ]
        let ordered = ConnectionList.order(rows) { Double($0.downRate) }
        // Busiest first, idle ones newest first; then the latest end first.
        #expect(ordered.map(\.id) == [4, 2, 6, 3, 5, 1])
    }

    @Test func filterKeepsActiveOrFailed() {
        let rows = [row(1), row(2, kind: .ended, failure: "超时"), row(3, kind: .ended), row(4, kind: .rejected, failure: "拦截")]
        #expect(rows.filter(ConnectionList.Filter(onlyActive: true).admits).map(\.id) == [1])
        #expect(rows.filter(ConnectionList.Filter(onlyFailed: true).admits).map(\.id) == [2, 4])
        #expect(ConnectionList.Filter().isEmpty && !ConnectionList.Filter(onlyFailed: true).isEmpty)
    }

    @Test func searchFindsTheService() {
        #expect(row(1, service: "YouTube").matches("youtube"))
        #expect(!row(2).matches("youtube"))
    }

    @Test func oldIdentifiersKeepTheirLinkAndNeverBorrowTheDomainIcon() {
        for id in ["atlas:apple-music", "legacy:apple-music", "apple-music"] {
            var learned = row(1)
            learned.apply(FlowTraffic(
                domain: "api.music.apple.com", downloadRate: 0, downloadedBytes: 0, id: 1, registrableDomain: "apple.com",
                service: id, uploadRate: 0, uploadedBytes: 0))
            learned.apply(FlowTraffic(downloadRate: 0, downloadedBytes: 0, id: 1, uploadRate: 0, uploadedBytes: 0))
            #expect(learned.matches(id) && learned.siteDomain == nil)
        }
        let rejected = FlowRow(rejection: FlowRejection(
            cause: .rule, destination: "192.0.2.1:443", domain: "mp.weixin.qq.com", id: 2, inbound: "in", method: .default,
            network: .tcp, reason: "rule 1", registrableDomain: "qq.com", service: "wechat", source: "s"), at: 1)
        #expect(rejected.siteDomain == nil)
    }

    @Test func domainComesFromTheKernelAndPreservesTheTargetHost() {
        var flow = row(1)
        flow.domain = "cdn.tenant.github.io"
        #expect(flow.siteDomain == nil)
        flow.registrable = "tenant.github.io"
        #expect(flow.siteDomain == "tenant.github.io")
        flow.service = "tenant.github.io"
        #expect(flow.siteDomain == nil)
    }

    @Test func visibleTargetIsSearchableWithItsPort() {
        var flow = row(1, service: "apple")
        flow.domain = "gateway.icloud.com"
        #expect(flow.targetAddress == "gateway.icloud.com:443")
        #expect(flow.matches("gateway.icloud.com:443"))
        flow.domain = "support.apple.com"
        #expect(flow.matches("support.apple.com:443"))
    }

    @Test func targetUsesOnlyTheAddressAndPortThatAreKnown() {
        var flow = row(1, kind: .rejected, service: "tailscale")
        flow.domain = nil
        #expect(flow.targetAddress == "192.0.2.1:443")
        flow.destination = "[2001:db8::1]:5353"
        #expect(flow.targetAddress == "[2001:db8::1]:5353")
        flow.destination = "2001:db8::1"
        #expect(flow.targetAddress == "2001:db8::1")
        flow.destination = ""
        #expect(flow.targetAddress == nil)
        flow.domain = "relay.example.org"
        #expect(flow.targetAddress == "relay.example.org")
    }

    @Test func failuresInAWord() {
        #expect(FlowRow.failure(.error, nil, code: .outboundTimeout) == "超时")
        #expect(FlowRow.failure(.error, nil, code: .flowRelayFailed, params: ["peer": .string("remote"), "io_kind": .string("connection reset")]) == "被重置")
        // The app closing its own connection is not a failure.
        #expect(FlowRow.failure(.error, nil, code: .flowRelayFailed, params: ["peer": .string("app"), "io_kind": .string("connection reset")]) == nil)
        #expect(FlowRow.failure(.completed, nil, code: .flowCompleted) == nil)
        #expect(FlowRow.failure(.idleTimeout, nil) == nil)
        // A kernel without codes: from the error's words.
        #expect(FlowRow.failure(.error, "connect: timed out") == "超时")
        #expect(FlowRow.failure(.error, "app upload: connection reset") == nil)
        #expect(FlowRow(rejection: FlowRejection(cause: .rule, destination: "192.0.2.1:443", id: 1, inbound: "in", method: .default, network: .tcp, reason: "rule 1", source: "s"), at: 1).failure == "拦截")
    }

    @Test func mergingKeepsFailuresApart() {
        var a = row(1, kind: .ended)
        var b = row(2, kind: .ended, failure: "超时")
        var c = row(3, kind: .ended)
        a.domain = "same.example.com"
        b.domain = "same.example.com"
        c.domain = "same.example.com"
        a.destination = "192.0.2.1:443"
        b.destination = "192.0.2.1:443"
        c.destination = "192.0.2.1:443"
        let merged = FlowMerge.merge([a, b, c])
        #expect(merged.map(\.count) == [2, 1])
    }

    @Test func trafficBringsTheStagesOnce() {
        var r = row(1)
        let stages = FlowTiming(connectMs: 40, firstDownloadMs: 90, handoffMs: 50)
        r.apply(FlowTraffic(downloadRate: 10, downloadedBytes: 10, id: 1, timing: stages, uploadRate: 0, uploadedBytes: 0))
        #expect(r.timing == stages)
        // Later seconds carry none and keep what came.
        r.apply(FlowTraffic(downloadRate: 0, downloadedBytes: 10, id: 1, uploadRate: 0, uploadedBytes: 0))
        #expect(r.timing == stages)
    }
}
