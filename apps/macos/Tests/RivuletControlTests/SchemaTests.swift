import Foundation
import Testing

@testable import RivuletControl

/// Responses and events captured from a real `rivulet run`, plus
/// hand-written samples for what a loopback kernel cannot produce. The schema itself has
/// no examples.
enum Fixture {
    static func data(_ name: String) throws -> Data {
        let url = try #require(Bundle.module.url(forResource: name, withExtension: "json", subdirectory: "Fixtures"))
        return try Data(contentsOf: url)
    }

    static func result<P, R>(_ method: RPCMethod<P, R>, _ name: String) throws -> R {
        try JSONDecoder().decode(ResultEnvelope<R>.self, from: data(name)).result
    }

    static func handwritten(_ key: String) throws -> Data {
        let all = try JSONSerialization.jsonObject(with: data("handwritten")) as! [String: Any]
        return try JSONSerialization.data(withJSONObject: all[key]!)
    }
}

struct ResultEnvelope<R: Decodable>: Decodable {
    let result: R
}

struct EventEnvelope: Decodable {
    let params: Update
}

@Suite struct SchemaTests {
    @Test func decodesCapturedResults() throws {
        let info = try Fixture.result(Methods.daemonInfo, "daemon.info")
        #expect(info.generation >= 1)
        #expect(!info.version.isEmpty)
        let withOverlay = try Fixture.result(Methods.daemonInfo, "daemon.info.overlay")
        #expect(withOverlay.overlays?.count == 1)
        #expect(withOverlay.overlays?.nextExpiryMs != nil)

        let state = try Fixture.result(Methods.stateGet, "state.get")
        #expect(state.selectors["proxy"] == "direct")
        #expect(state.groups["proxy"]?.members == ["direct", "naive-dead", "block"])
        #expect(state.latency["block"]?.error?.kind == .blocked)
        #expect(state.latency["direct"]?.coldMs != nil)

        let stats = try Fixture.result(Methods.statsGet, "stats.get")
        #expect(stats.residentBytes > 0)
        #expect(!stats.outbounds.isEmpty)

        for resolution in ["second", "minute", "quarter_hour"] {
            let h = try Fixture.result(Methods.trafficHistory, "traffic.history.\(resolution)")
            #expect(h.resolution == TrafficResolution(rawValue: resolution))
        }
        let tests = try Fixture.result(Methods.outboundsTest, "outbounds.test")
        #expect(tests.contains { $0.error?.kind == .connect })

        let page = try Fixture.result(Methods.configGet, "config.get")
        let config = try JSONDecoder().decode(ConfigView.self, from: Data(page.text.utf8))
        #expect(config.config["nodes"]?.arrayValue?.isEmpty == false)
        let history = try Fixture.result(Methods.configHistory, "config.history")
        #expect(history.first?.source == .startup && history.first?.changes.items.count == 3)
        _ = try Fixture.result(Methods.ruleSetList, "rule_set.list")
        _ = try Fixture.result(Methods.tailscaleStatus, "tailscale.status")
        let flows = try Fixture.result(Methods.flowsList, "flows.list")
        #expect(flows.flows.first?.route.outbound == "direct")
        // Closed and rejected flows as a 2026-12 kernel sends them, redacted.
        let closed = try Fixture.result(Methods.flowsList, "flows.list.closed")
        #expect(closed.total == 1661)
        #expect(closed.flows.map(\.app) == ["example.app", "example.player", nil])
        #expect(closed.flows[0].end?.code?.rawValue == "flow.relay_failed")
        #expect(closed.flows[0].timing?.reused == true)
        #expect(closed.flows[2].rejection != nil)
        let logs = try Fixture.result(Methods.logsRead, "logs.read")
        #expect(!logs.entries.isEmpty)
        let overlays = try Fixture.result(Methods.overlayList, "overlay.list")
        #expect(overlays.first?.note == "test")
        let added = try Fixture.result(Methods.overlayAdd, "overlay.add")
        #expect(added.expiresAtMs != nil)
    }

    @Test func decodesErrors() throws {
        struct Envelope: Decodable { let error: RpcError }
        let e = try JSONDecoder().decode(Envelope.self, from: Fixture.data("error.unknown_method")).error
        #expect(e.code == -32601)
        let large = try JSONDecoder().decode(Envelope.self, from: Fixture.data("error.message_too_large")).error
        #expect(large.code == ErrorCode.messageTooLarge)
        #expect(large.reasonCode?.rawValue == "rpc.message_too_large")
    }

    @Test func decodesCapturedEvents() throws {
        let raw = try JSONSerialization.jsonObject(with: Fixture.data("events")) as! [Any]
        var kinds: Set<String> = []
        for item in raw {
            let update = try JSONDecoder().decode(EventEnvelope.self, from: JSONSerialization.data(withJSONObject: item)).params
            guard case .event(let notice) = update else { continue }
            if case .unknown = notice.payload { Issue.record("unknown kind \(notice.payload.kind)") }
            kinds.insert(notice.payload.kind)
        }
        #expect(kinds.isSuperset(of: ["config_applied", "selector_changed", "latency_tested", "traffic", "flow_opened"]))
    }

    @Test func decodesHandwrittenSamples() throws {
        let ts = try JSONDecoder().decode(ResultEnvelope<[TailscaleStatus]>.self, from: Fixture.handwritten("tailscale.status")).result
        #expect(ts[0].state == .running)
        #expect(ts[0].peers.count == 3)
        #expect(ts[0].peers[1].tags == [])
        #expect(ts[0].peers[2].path == .relay)
        #expect(ts[1].state == .needsLogin)
        #expect(ts[1].loginUrl != nil)

        let sets = try JSONDecoder().decode(ResultEnvelope<[RuleSetStatus]>.self, from: Fixture.handwritten("rule_set.list")).result
        #expect(sets[1].result == .failed)
        #expect(sets[1].type == .remote)

        let events = try JSONSerialization.jsonObject(with: Fixture.handwritten("events")) as! [Any]
        let updates = try events.map {
            try JSONDecoder().decode(EventEnvelope.self, from: JSONSerialization.data(withJSONObject: $0)).params
        }
        guard case .event(let first) = updates[0], case .routingProblem(.flowLimit(let full)) = first.payload else {
            Issue.record("not a routing problem: \(updates[0])")
            return
        }
        #expect(first.generation == 3)
        #expect(full.limit == 4096)
        #expect(updates[1] == .lost(12))
        guard case .event(let future) = updates[4], case .unknown(let kind, _) = future.payload else {
            Issue.record("future kind not kept: \(updates[4])")
            return
        }
        #expect(kind == "a_future_kind")
        #expect(future.generation == 4)
    }

    @Test func unknownEnumValuesSurvive() throws {
        let value = try JSONDecoder().decode(TailscalePath.self, from: Data(#""wormhole""#.utf8))
        #expect(value == .unknown("wormhole"))
        #expect(String(data: try JSONEncoder().encode(value), encoding: .utf8) == #""wormhole""#)
        #expect(TailscaleState(rawValue: "needs_approval") == .needsApproval)
        #expect(TrafficResolution.quarterHour.rawValue == "quarter_hour")
    }

    @Test func internallyTaggedValuesRoundTrip() throws {
        let enc = JSONEncoder()
        enc.outputFormatting = .sortedKeys
        func text(_ v: some Encodable) throws -> String { String(data: try enc.encode(v), encoding: .utf8)! }
        func decode<T: Decodable>(_: T.Type, _ s: String) throws -> T { try JSONDecoder().decode(T.self, from: Data(s.utf8)) }

        let node = try decode(ObservationPath.self, #"{"kind":"node","instance":3,"tag":"hk"}"#)
        #expect(node == .node(.init(instance: 3, tag: "hk")))
        #expect(try text(node) == #"{"instance":3,"kind":"node","tag":"hk"}"#)
        #expect(try text(ObservationPath.direct(.init(network: 9))) == #"{"kind":"direct","network":9}"#)
        #expect(try decode(PathFact.self, #"{"kind":"ipv6_unreachable"}"#) == .ipv6Unreachable)
        #expect(try text(PathFact.ipv6Unreachable) == #"{"kind":"ipv6_unreachable"}"#)
        #expect(try decode(PathFact.self, #"{"kind":"suspect_dns","name":"a.example"}"#) == .suspectDns(.init(name: "a.example")))
        #expect(try decode(PathFact.self, #"{"kind":"quic_unreachable"}"#) == .quicUnreachable)
        #expect(try decode(PathFact.self, #"{"kind":"mtu_blackhole"}"#) == .mtuBlackhole)
        #expect(
            try decode(PathFact.self, #"{"kind":"captive_portal","portal":"http://wifi.example/"}"#)
                == .captivePortal(.init(portal: "http://wifi.example/")))
        #expect(try decode(PathFact.self, #"{"kind":"captive_portal"}"#) == .captivePortal(.init()))
        #expect(try decode(RejectCause.self, #""observation""#) == .observation)

        let future = try decode(ObservationPath.self, #"{"id":1,"kind":"tunnel"}"#)
        #expect(future.kind == "tunnel")
        #expect(try text(future) == #"{"id":1,"kind":"tunnel"}"#)
    }

    @Test func encodesParameters() throws {
        let enc = JSONEncoder()
        enc.outputFormatting = .sortedKeys
        func text(_ v: some Encodable) throws -> String { String(data: try enc.encode(v), encoding: .utf8)! }
        #expect(try text(Empty()) == "{}")
        #expect(try text(Selection(group: "proxy", member: "a")) == #"{"group":"proxy","member":"a"}"#)
        #expect(
            try text(Selection(connectionPolicy: .preserve, group: "proxy", member: "a"))
                == #"{"connection_policy":"preserve","group":"proxy","member":"a"}"#)
        #expect(try text(TrafficQuery(resolution: .minute)) == #"{"resolution":"minute"}"#)
        #expect(try text(Subscribe(kinds: [.traffic, .selectorChanged])) == #"{"kinds":["traffic","selector_changed"]}"#)
        #expect(try text(CloseSelection.flowId(7)) == #"{"flow_id":7}"#)
        #expect(
            try text(Explain(variant: .destination("example.com:443"), resolve: true))
                == #"{"destination":"example.com:443","resolve":true}"#)
    }

    @Test func methodCatalogueMatchesSchema() throws {
        // Every method the kernel's schema declares has an entry.
        let schemaURL = URL(fileURLWithPath: #filePath)
            .deletingLastPathComponent()  // RivuletControlTests
            .deletingLastPathComponent()  // Tests
            .deletingLastPathComponent()  // macos
            .deletingLastPathComponent()  // apps
            .deletingLastPathComponent()  // repository root
            .appendingPathComponent("crates/control/schema/control.json")
        let schema = try JSONSerialization.jsonObject(with: Data(contentsOf: schemaURL)) as? [String: Any]
        let declared = try #require(schema?["x-methods"] as? [[String: Any]]).compactMap { $0["name"] as? String }
        #expect(Set(Methods.names) == Set(declared))
        #expect(Methods.selectorSelect.level == .modifyState)
        #expect(Methods.outboundsTest.level == .testTraffic)
    }
}

@Suite struct SocketLocatorTests {
    @Test func followsTheKernelsRules() {
        #expect(SocketLocator.candidates(override: "/x/c.sock", environment: ["TMPDIR": "/t/"]) == ["/x/c.sock"])
        #expect(
            SocketLocator.candidates(override: nil, environment: ["RIVULET_RUNTIME_DIR": "/r", "TMPDIR": "/t/"])
                == ["/r/control.sock"])
        #expect(
            SocketLocator.candidates(override: nil, environment: ["TMPDIR": "/var/folders/x/T/"])
                == ["/var/folders/x/T/rivulet/control.sock", "/var/run/rivulet/control.sock"])
        #expect(
            SocketLocator.candidates(override: nil, environment: ["XDG_RUNTIME_DIR": "/run/u", "TMPDIR": "/t"])
                == ["/run/u/rivulet/control.sock", "/var/run/rivulet/control.sock"])
        // Relative values are ignored, as the XDG specification says.
        #expect(
            SocketLocator.candidates(override: "", environment: ["XDG_RUNTIME_DIR": "run", "TMPDIR": "/t"])
                == ["/t/rivulet/control.sock", "/var/run/rivulet/control.sock"])
    }
}
