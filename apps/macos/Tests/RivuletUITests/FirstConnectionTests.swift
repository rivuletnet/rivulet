import RivuletControl
import Testing

@testable import RivuletKit

@Suite struct FirstConnectionTests {
    private let response = Flow(
        destination: "example.org:443", downloadedBytes: 20, generation: 1, id: 1,
        inbound: "tun", network: .tcp, route: RouteSummary(outbound: "A", reason: "final"),
        source: "192.0.2.1:54321", startedMs: 100)

    @Test func requiresAnApplicationResponseFromThisSession() {
        var probe = response
        probe.route.kernel = KernelRoute(class: "test", key: "node")
        var pending = response
        pending.downloadedBytes = 0
        pending.uploadedBytes = 20
        var dropped = response
        dropped.state = .dropped
        var unrouted = response
        unrouted.route.outbound = ""
        var old = response
        old.startedMs = 99
        #expect(FirstConnection.observed([probe, pending, dropped, unrouted, old], since: 100) == nil)
        #expect(FirstConnection.observed([response, probe], since: 100) == response)
    }

    @Test func onlyAResponseForTheRequestedHostAndPortCanVerifyARule() {
        var resolved = response
        resolved.domain = "example.org"
        resolved.destination = "192.0.2.12:443"
        #expect(FirstConnection.observed([resolved], since: 100, target: "EXAMPLE.org:443") == resolved)
        #expect(FirstConnection.observed([resolved], since: 101, target: "example.org:443") == nil)
        #expect(FirstConnection.observed([resolved], since: 100, target: "example.org:8443") == nil)
        #expect(FirstConnection.observed([resolved], since: 100, target: "other.example.org:443") == nil)
    }

    @Test func findsAShortVisitAfterReturningFromBrowser() {
        var short = response
        short.state = .closed
        short.startedMs = 101
        short.endedMs = 102
        #expect(FirstConnection.observed([short, response], since: 100) == short)
    }
}
