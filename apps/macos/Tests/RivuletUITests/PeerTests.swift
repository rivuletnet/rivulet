import Foundation
import RivuletControl
import Testing

@testable import RivuletKit
@testable import RivuletUI

@Suite struct PeerTextTests {
    @Test func aPeersSystem() {
        #expect(PeerText.osName("macOS") == "macOS" && PeerText.osName("linux") == "Linux" && PeerText.osName("") == "—")
        #expect(PeerText.symbol(os: "iOS") == "iphone" && PeerText.symbol(os: "plan9") == "desktopcomputer")
    }
}

@MainActor @Suite struct ExitNodeTests {
    @Test func choosingTheExitNodeAsksTheKernelAndLeavesTheSettings() async throws {
        let kernel = SampleKernel()
        let store = KernelStore(connection: kernel)
        store.start()
        try #require(await until { store.tailscale.first?.peers.isEmpty == false })
        let ts = store.tailscale[0]
        let tokyo = ts.peers.first { $0.hostname == "tokyo-vps" }!
        store.useExitNode(tokyo, in: ts)
        try #require(await until { kernel.sent.contains { $0.method == "tailscale.set_exit_node" } })
        let sent = kernel.sent.last { $0.method == "tailscale.set_exit_node" }!.params
        #expect(sent.contains(#""node":"tokyo-vps.example.ts.net""#) && sent.contains(#""name":"ts""#))
        // The configured one drops the choice instead of choosing it.
        let office = ts.peers.first { $0.hostname == "office-pc" }!
        store.useExitNode(office, in: ts)
        try #require(await until { kernel.sent.filter { $0.method == "tailscale.set_exit_node" }.count == 2 })
        #expect(!kernel.sent.last { $0.method == "tailscale.set_exit_node" }!.params.contains("node"))
        #expect(!kernel.sent.contains { $0.method == "config.write" || $0.method == "overlay.add" })
        store.turnOffExitNode(endpoint: ts.name)
        try #require(await until { kernel.sent.filter { $0.method == "tailscale.set_exit_node" }.count == 3 })
        let off = kernel.sent.last { $0.method == "tailscale.set_exit_node" }!.params
        #expect(off.contains(#""off":true"#) && !off.contains("node"))
    }

    @Test func pingShowsTheAnswer() async throws {
        let kernel = SampleKernel()
        let store = KernelStore(connection: kernel)
        store.start()
        try #require(await until { store.tailscale.first?.peers.isEmpty == false })
        let p = store.tailscale[0].peers.first { $0.hostname == "tokyo-vps" }!
        store.ping(p, endpoint: "ts")
        #expect(await until { store.pingResult(p, endpoint: "ts").map { $0.state != .running } == true })
        #expect(store.pingResult(p, endpoint: "ts")?.text(relayName: { $0 }) == "38 ms · 直连")
        let relayed = PeerPing(state: .answered(TailscalePingResult(ip: "100.64.0.8", latencyMs: 182.44, peer: "pixel", relay: "tok")))
        #expect(relayed.text(relayName: { $0 == "tok" ? "Tokyo" : $0 }) == "182 ms · 经中继 Tokyo")
    }

    @Test func discoveryShowsEveryAttemptAndStopsAtTheFirstDirectReply() async {
        let via = TailscalePingResult(ip: "100.64.0.8", latencyMs: 80, peer: "nas", relay: "tok")
        let direct = TailscalePingResult(directAddress: "192.0.2.1:41641", ip: "100.64.0.8", latencyMs: 8, peer: "nas")
        var calls = 0
        var updates: [PeerPing] = []
        await PeerPing.probe(pause: .zero) {
            calls += 1
            if calls == 1 { throw RpcError(code: -32602, message: "no answer from 100.64.0.8 within 5s") }
            return calls == 2 ? via : direct
        } update: { updates.append($0) }
        #expect(calls == 3)
        #expect(updates.map(\.state) == [.running, .running, .answered(direct)])
        #expect(updates.last?.samples == [nil, via, direct])
    }

    @Test func silenceAndControlFailureAreDifferent() async {
        var last: PeerPing?
        await PeerPing.probe(pause: .zero) {
            throw RpcError(code: -32602, message: "no disco pong (timed out)")
        } update: { last = $0 }
        #expect(last?.state == .noReply && last?.samples.count == 10)
        await PeerPing.probe(pause: .zero) {
            throw RpcError(code: ErrorCode.timeout, message: "kernel timeout")
        } update: { last = $0 }
        guard case .failed = last?.state else { Issue.record("A control error is not a peer timeout"); return }
        #expect(last?.samples.isEmpty == true)
        let relay = TailscalePingResult(ip: "100.64.0.8", latencyMs: 82, peer: "nas", relay: "tok")
        await PeerPing.probe(pause: .zero) { relay } update: { last = $0 }
        #expect(last?.samples.count == 10 && last?.state == .answered(relay))
    }

    @Test func cancellingAPeerDoesNotAffectAnotherEndpointOrRestartDiscovery() async throws {
        let kernel = SampleKernel()
        let store = KernelStore(connection: kernel)
        store.start()
        try #require(await until { store.tailscale.first?.peers.isEmpty == false })
        var other = try #require(store.tailscale.first)
        other.name = "second"
        store.tailscale.append(other)
        let peer = try #require(other.peers.first)
        let relay = TailscalePingResult(ip: "100.64.0.8", latencyMs: 82, peer: peer.name, relay: "tok")
        kernel.respond(Methods.tailscalePing.name, with: relay)
        store.ping(peer, endpoint: "ts")
        store.ping(peer, endpoint: "ts")
        #expect(await until { store.pingResult(peer, endpoint: "ts")?.samples.count == 1 })
        #expect(store.pingResult(peer, endpoint: other.name) == nil)
        store.stopPing(peer, endpoint: "ts")
        #expect(store.pingResult(peer, endpoint: "ts")?.state == .stopped)
        #expect(kernel.sent.filter { $0.method == Methods.tailscalePing.name }.count == 1)
        store.ping(peer, endpoint: other.name)
        store.tailscale.removeAll { $0.name == other.name }
        #expect(store.pingResult(peer, endpoint: other.name) == nil)
        #expect(store.pingResult(peer, endpoint: "ts")?.state == .stopped)
    }

    private func status(chosen: Bool?, configured: String?, usable: Bool = true) -> TailscaleStatus {
        TailscaleStatus(
            configuredExitNode: configured,
            exitNode: TailscaleExitNode(
                allowLanAccess: false, chosen: chosen, peer: "tokyo-vps.example.ts.net", selector: "tokyo-vps", usable: usable),
            magicDnsSuffix: "example.ts.net", name: "ts", state: .running)
    }

    @Test func theHeaderSaysWhoChoseIt() {
        #expect(ExitNodeText.summary(status(chosen: true, configured: "office")) == "tokyo-vps · 手选 · 本机设置 office")
        #expect(ExitNodeText.summary(status(chosen: true, configured: nil)) == "tokyo-vps · 手选")
        #expect(ExitNodeText.summary(status(chosen: true, configured: "tokyo-vps")) == "tokyo-vps · 手选")
        #expect(ExitNodeText.summary(status(chosen: nil, configured: "tokyo-vps")) == "tokyo-vps · 本机设置")
        #expect(ExitNodeText.summary(status(chosen: true, configured: "office", usable: false)) == "tokyo-vps · 手选 · 本机设置 office")
        var off = status(chosen: nil, configured: "office")
        off.exitNode = nil
        off.exitNodeOff = true
        #expect(ExitNodeText.summary(off) == "关 · 手选 · 本机设置 office")
        // What 恢复 goes back to: this device's setting, once something else was chosen.
        #expect(ExitNodeText.restorable(off) == "office")
        #expect(ExitNodeText.restorable(status(chosen: true, configured: "office")) == "office")
        #expect(ExitNodeText.restorable(status(chosen: true, configured: nil)) == nil)
        #expect(ExitNodeText.restorable(status(chosen: false, configured: "tokyo-vps")) == nil)
    }

    @Test func portMappingInWords() {
        let held = TailscalePortMapping(externalAddress: "203.0.113.5:41641", natPmp: true, pcp: false, protocol: "nat-pmp", upnp: false)
        #expect(ExitNodeText.portMapping(held) == "NAT-PMP · 203.0.113.5:41641")
        #expect(ExitNodeText.portMapping(TailscalePortMapping(natPmp: false, pcp: false, upnp: true)) == "没有")
    }

    @Test func peerLatencyComesFromTheStatus() {
        let store = KernelStore(connection: SampleKernel())
        var p = TailscalePeer(addresses: [], exitNode: false, hostname: "nas", id: "n", name: "nas.example.ts.net", path: .direct, subnetsAccepted: false)
        #expect(store.peerLatency(p, endpoint: "ts") == nil)
        p.latencyMs = 0.4
        #expect(LatencyText.short(store.peerLatency(p, endpoint: "ts")) == "<1 ms")
        p.latencyMs = 38.9
        #expect(LatencyText.short(store.peerLatency(p, endpoint: "ts")) == "38 ms")
        p.path = .relay
        p.relayName = "Tokyo"
        #expect(store.peerLatency(p, endpoint: "ts")?.url == "经中继 Tokyo的往返 39 ms")
    }
}

@MainActor @Suite struct TailscalePageTests {
    func started() async throws -> (SampleKernel, KernelStore) {
        let kernel = SampleKernel()
        let store = KernelStore(connection: kernel)
        store.start()
        try #require(await until { store.tailscale.first?.peers.isEmpty == false })
        return (kernel, store)
    }

    @Test func aDeviceInOneLine() {
        let now = Date(timeIntervalSince1970: 100_000)
        var p = TailscalePeer(
            addresses: ["100.64.0.2", "fd7a::2"], exitNode: true, hostname: "nas", id: "1", lastSeenMs: 100_000_000 - 3 * 3_600_000,
            name: "nas.example.ts.net", online: false, os: "linux", osVersion: "6.8.0", path: .idle, subnets: ["192.168.1.0/24"],
            subnetsAccepted: false)
        #expect(PeerText.line(p) == "Linux 6.8.0 · 100.64.0.2")
        #expect(PeerText.lastOnline(p, now: now) == "3 小时前在线")
        #expect(PeerText.roles(p).map(\.text) == ["可当出口节点", "子网 192.168.1.0/24（本机未接受）"])
        p.osVersion = nil
        p.lastSeenMs = nil
        #expect(PeerText.system(p) == "Linux" && PeerText.lastOnline(p, now: now) == "离线")
    }

    @Test func theListKeepsWhatTheFilterAndSearchKeep() async throws {
        let (_, store) = try await started()
        let model = TailscaleModel(store: store)
        #expect(model.shown.count == 10 && !model.narrowed)
        // Online first: the last three are offline.
        #expect(model.shown.suffix(3).allSatisfy { $0.online != true })
        model.filter.online = true
        #expect(model.shown.count == 7 && model.filter.summary == "只看在线")
        model.filter.exit = true
        #expect(model.shown.map(\.hostname) == ["office-pc", "tokyo-vps"])
        model.filter = TailscaleFilter()
        model.search = "tag:server"
        #expect(model.shown.map(\.hostname) == ["nas", "tokyo-vps"])
        #expect(model.choose(named: "ipad") && model.selected?.hostname == "ipad")
        #expect(model.shown.contains { $0.id == model.selection })
        #expect(!model.choose(named: "nobody"))
    }

    @Test func remembersOnlyTheChosenTabPerEndpointAcrossWindows() async throws {
        let suite = "rivulet-peer-scopes-\(UUID().uuidString)"
        let preferences = try #require(UserDefaults(suiteName: suite))
        defer { preferences.removePersistentDomain(forName: suite) }
        let (_, store) = try await started()
        let tag = try #require(store.tailscale.first?.name)
        let first = TailscaleModel(store: store)
        first.scopePreferences = preferences
        first.endpoint = tag
        first.filter.scope = .online
        first.filter.files = true
        first.search = "nas"
        first.endpoint = "another"
        #expect(!first.narrowed)
        first.filter.scope = .relay
        first.endpoint = tag
        #expect(first.filter == TailscaleFilter(online: true) && first.search.isEmpty)

        // Revealing an offline peer should not overwrite the saved tab.
        let offline = try #require(store.tailscale.first?.peers.first { $0.online == false })
        #expect(first.choose(named: offline.name) && !first.narrowed)
        let reopened = TailscaleModel(store: store)
        reopened.scopePreferences = preferences
        #expect(reopened.filter.scope == .online && reopened.shown.count == 7)
        reopened.filter = TailscaleFilter()
        reopened.endpoint = "another"
        #expect(reopened.filter.scope == .relay)
        reopened.endpoint = tag
        #expect(!reopened.narrowed)
    }

    @Test func routeCountsFollowTheSearchButIgnoreTheSelectedTab() async throws {
        let (_, store) = try await started()
        let model = TailscaleModel(store: store)
        model.filter.scope = .relay
        #expect(model.directory.counts == [.all: 10, .online: 7, .direct: 5, .relay: 2, .offline: 3])
        #expect(model.shown.map(\.hostname) == ["ipad", "pixel"])
        model.search = "TOKYO"
        #expect(model.directory.counts[.all] == 3)
        #expect(model.shown.count == 2)
        model.filter.exit = true
        #expect(model.shown.isEmpty && model.directory.counts[.direct] == 1)
        #expect(model.choose(named: "macbook"))
        #expect(!model.narrowed && model.shown.contains { $0.id == model.selection })
        model.search = "mac"
        model.endpoint = "another"
        #expect(!model.narrowed && model.selection == nil)
    }

    @Test func aMissingStatusNeverCountsAsOfflineOrAsADirectConnection() {
        let peers: [(Bool?, TailscalePath?)] = [(nil, .direct), (false, .relay), (true, .idle), (true, .unknown("future"))]
        let directory = PeerDirectory(peers, scope: .online, matches: { _ in true }, status: { $0 })
        #expect(directory.counts == [.all: 4, .online: 2, .direct: 0, .relay: 0, .offline: 1])
        let unknown = PeerDirectory([(nil, .direct)] as [(Bool?, TailscalePath?)], scope: .all, matches: { _ in true }, status: { $0 })
        #expect(unknown.counts == [.all: 1])
        #expect(directory.rows.count == 2)
    }

    @Test func theExitNodeMenuAndItsRestore() async throws {
        let (kernel, store) = try await started()
        var ts = store.tailscale[0]
        // The sample chose tokyo-vps over the configuration's office-pc.
        #expect(ExitNodeText.options(ts).map(\.hostname) == ["office-pc", "tokyo-vps"])
        #expect(ExitNodeText.current(ts) == ts.peers.first { $0.hostname == "tokyo-vps" }?.id)
        #expect(ExitNodeText.restorable(ts) == "office-pc")
        // As configured: nothing to restore.
        ts.exitNode?.chosen = false
        #expect(ExitNodeText.restorable(ts) == nil)
        // None over a configured one is a choice of its own; none without one drops the choice.
        store.chooseExitNode(nil, in: ts)
        try #require(await until { kernel.sent.contains { $0.method == "tailscale.set_exit_node" && $0.params.contains(#""off":true"#) } })
        ts.configuredExitNode = nil
        store.chooseExitNode(nil, in: ts)
        try #require(await until { kernel.sent.filter { $0.method == "tailscale.set_exit_node" }.count == 2 })
        let last = kernel.sent.last { $0.method == "tailscale.set_exit_node" }!.params
        #expect(!last.contains("off") && !last.contains("node"))
    }

    @Test func receivedFilesAreListedUnderTheSender() async throws {
        let (kernel, store) = try await started()
        kernel.push(.taildropReceived(TaildropReceived(filename: "a.pdf", from: "macbook", name: "ts", size: 4)))
        #expect(await until { !store.received.isEmpty })
        let mac = store.tailscale[0].peers.first { $0.hostname == "macbook" }!
        let ipad = store.tailscale[0].peers.first { $0.hostname == "ipad" }!
        #expect(store.received(from: mac, endpoint: "ts").map(\.filename) == ["a.pdf"])
        #expect(store.received(from: ipad, endpoint: "ts").isEmpty)
        // A device of the same name behind another endpoint did not send it.
        #expect(store.received(from: mac, endpoint: "work").isEmpty)
    }
}
