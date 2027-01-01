import Foundation
import RivuletControl

/// A Tailscale peer in words and symbols, for the peer rows and inspector.
public enum PeerText {
    /// An SF Symbol for the peer's system.
    public static func symbol(os: String) -> String {
        switch os.lowercased() {
        case "ios", "ipados": "iphone"
        case "android": "smartphone"
        case "macos", "darwin": "laptopcomputer"
        case "windows": "pc"
        case "linux", "freebsd", "openbsd": "server.rack"
        case "tvos": "appletv"
        default: "desktopcomputer"
        }
    }

    /// The system's usual name: `macOS`, `iOS`, `Linux`.
    public static func osName(_ os: String) -> String {
        ["macos": "macOS", "darwin": "macOS", "ios": "iOS", "ipados": "iPadOS", "android": "Android", "windows": "Windows",
         "linux": "Linux", "freebsd": "FreeBSD", "openbsd": "OpenBSD", "tvos": "tvOS"][os.lowercased()] ?? (os.isEmpty ? "—" : os)
    }
}

extension KernelStore {
    /// The round trip to a peer, over its direct path or its DERP relay, as `tailscale.status`
    /// last reported it; nil while the peer is idle.
    public func peerLatency(_ peer: TailscalePeer, endpoint tag: String) -> LatencyResult? {
        guard let ms = peer.latencyMs else { return nil }
        let how = peer.path == .relay ? L("经中继%@的往返", (peer.relayName ?? peer.relay).map { " \($0)" } ?? "") : L("直连路径的往返")
        return LatencyResult(
            coldMs: UInt64(max(0, ms.rounded(.down))), outbound: peer.name, testedAtMs: UInt64(Date().timeIntervalSince1970 * 1000),
            url: "\(how) \(Format.ms(ms))")
    }

    public func pingResult(_ peer: TailscalePeer, endpoint: String) -> PeerPing? {
        peerPings[.init(endpoint: endpoint, id: peer.id)]
    }

    /// Only one user-initiated request per endpoint and peer at a time.
    public func ping(_ peer: TailscalePeer, endpoint: String) {
        let key = PeerPing.Key(endpoint: endpoint, id: peer.id)
        guard status.isOpen, peerPings[key]?.state != .running else { return }
        pingTasks[key]?.cancel()
        peerPings[key] = PeerPing(state: .running)
        pingTasks[key] = Task { [weak self, connection] in
            await PeerPing.probe {
                try await connection.call(Methods.tailscalePing, TailscalePing(name: endpoint, peer: peer.name))
            } update: { result in
                self?.peerPings[key] = result
            }
            // Expire only the row indicator. The inspector keeps the last run.
            do { try await Task.sleep(for: .seconds(60)) } catch { return }
            self?.peerPings[key]?.recent = false
            self?.pingTasks[key] = nil
        }
    }

    public func stopPing(_ peer: TailscalePeer, endpoint: String) {
        let key = PeerPing.Key(endpoint: endpoint, id: peer.id)
        guard peerPings[key]?.state == .running else { return }
        pingTasks.removeValue(forKey: key)?.cancel()
        peerPings[key]?.state = .stopped
        peerPings[key]?.recent = false
    }

    func prunePeerPings() {
        guard !peerPings.isEmpty else { return }
        let valid = Set(tailscale.filter { $0.state == .running }.flatMap { endpoint in
            endpoint.peers.map { PeerPing.Key(endpoint: endpoint.name, id: $0.id) }
        })
        for key in peerPings.keys where !valid.contains(key) {
            pingTasks.removeValue(forKey: key)?.cancel()
            peerPings[key] = nil
        }
    }

    /// Chooses `peer` as the endpoint's exit node at runtime (`tailscale.set_exit_node`), or,
    /// with nil, drops the choice so this device's `exit_node` setting applies again. The
    /// setting is not changed; the choice lasts across restarts until dropped.
    public func setExitNode(_ peer: TailscalePeer?, endpoint: String) {
        setExitNode(TailscaleSetExitNode(name: endpoint, node: peer?.name))
    }

    /// Uses no exit node, whatever this device's settings say, until undone.
    public func turnOffExitNode(endpoint: String) {
        setExitNode(TailscaleSetExitNode(name: endpoint, off: true))
    }

    private func setExitNode(_ request: TailscaleSetExitNode) {
        let connection = connection
        Task {
            do {
                let s = try await connection.call(Methods.tailscaleSetExitNode, request)
                if let i = tailscale.firstIndex(where: { $0.name == s.name }) { tailscale[i] = s } else { tailscale.append(s) }
            } catch {
                actionError = L("改出口节点失败：%@", KernelStore.message(error))
            }
        }
    }

    /// Uses `peer` as the exit node: dropping the runtime choice when this device's
    /// settings already name it, so that they apply again, else choosing it.
    public func useExitNode(_ peer: TailscalePeer, in status: TailscaleStatus) {
        setExitNode(ExitNodeText.isConfigured(peer, in: status) ? nil : peer, endpoint: status.name)
    }

    /// Reads every Tailscale endpoint's status again: latencies and traffic counters change
    /// without events, so the Tailscale page calls this every few seconds while shown.
    public func refreshTailscale() async {
        await loadTailscale(collectWaiting: false)
    }
}

/// The exit node in words, for the Tailscale page's header.
public enum ExitNodeText {
    /// `tokyo-vps · 手选 · 本机设置 office`, `office · 本机设置`, `关 · 手选 · 本机设置 office`. Whether
    /// it can be used now is the dot beside it.
    public static func summary(_ s: TailscaleStatus) -> String? {
        let configured = s.configuredExitNode.map { shortTailnetName($0, suffix: s.magicDnsSuffix) }
        if s.exitNodeOff == true {
            return ([TextTable.text(.word, "switch.off"), L("手选")] + [configured.map { L("本机设置 %@", $0) }].compactMap { $0 }).joined(separator: " · ")
        }
        guard let exit = s.exitNode else { return nil }
        let name = exit.peer.map { shortTailnetName($0, suffix: s.magicDnsSuffix) } ?? exit.selector
        guard exit.chosen == true else { return L("%@ · 本机设置", name) }
        var parts = [name, L("手选")]
        if let c = s.configuredExitNode, c != exit.selector, c != exit.peer, let configured { parts.append(L("本机设置 %@", configured)) }
        return parts.joined(separator: " · ")
    }

    /// Whether this device's `exit_node` setting names `peer`: by MagicDNS name, short name,
    /// device name or tailnet address.
    public static func isConfigured(_ peer: TailscalePeer, in s: TailscaleStatus) -> Bool {
        guard let c = s.configuredExitNode else { return false }
        return c == peer.name || c == peer.hostname || peer.addresses.contains(c) || c == shortTailnetName(peer.name, suffix: s.magicDnsSuffix)
    }

    /// `NAT-PMP · 203.0.113.5:41641`, or `没有`.
    public static func portMapping(_ m: TailscalePortMapping) -> String {
        guard let p = m.protocol else { return L("没有") }
        let name = ["nat-pmp": "NAT-PMP", "pcp": "PCP", "upnp": "UPnP"][p] ?? p
        return [name, m.externalAddress].compactMap { $0 }.joined(separator: " · ")
    }
}

/// A bounded DISCO run. Coordination presence is independent of the path.
public struct PeerPing: Sendable, Equatable {
    struct Key: Hashable { let endpoint, id: String }
    public enum State: Sendable, Equatable {
        case running
        case answered(TailscalePingResult)
        case failed(String)
        case noReply
        case stopped
    }

    public static let limit = 10
    public var state: State
    public internal(set) var recent = true
    public private(set) var atMs = UInt64(Date().timeIntervalSince1970 * 1000)
    /// A nil sample is a timed-out DISCO ping, never a local RPC failure.
    public private(set) var samples: [TailscalePingResult?] = []

    public init(state: State) {
        self.state = state
    }

    @MainActor static func probe(
        pause: Duration = .seconds(1),
        send: () async throws -> TailscalePingResult, update: (PeerPing) -> Void
    ) async {
        var run = PeerPing(state: .running)
        var lastAnswer: TailscalePingResult?
        for attempt in 1...limit {
            guard !Task.isCancelled else { return }
            let result: TailscalePingResult?
            do {
                result = try await send()
            } catch {
                guard !Task.isCancelled else { return }
                // Legacy kernels wrap a DISCO timeout in an invalid-request
                // error. A control socket timeout says nothing about a peer.
                guard let rpc = error as? RpcError, rpc.code == -32602,
                      rpc.message.contains("no answer from ") && rpc.message.contains(" within ") ||
                      rpc.message.contains("no disco pong (timed out)") else {
                    run.state = .failed(KernelStore.message(error))
                    update(run)
                    return
                }
                result = nil
            }
            guard !Task.isCancelled else { return }
            run.atMs = UInt64(Date().timeIntervalSince1970 * 1000)
            run.samples.append(result)
            if let result { lastAnswer = result }
            if result?.directAddress != nil || attempt == limit {
                run.state = lastAnswer.map(State.answered) ?? .noReply
                update(run)
                return
            }
            update(run)
            if result != nil {
                do { try await Task.sleep(for: pause) } catch { return }
            }
        }
    }

    public func text(relayName: (String) -> String) -> String {
        switch state {
        case .running: return L("探测中 %@/%@", samples.count + 1, Self.limit)
        case .stopped: return L("已停止")
        case .noReply: return L("%@ 次均无响应", samples.count)
        case .failed(let e): return L("探测失败 · %@", e)
        case .answered(let r):
            let how = r.directAddress != nil ? TextTable.text(.word, "mode.direct")
                : r.relay.map { L("经中继 %@", relayName($0)) } ?? L("路径未知")
            return "\(Format.ms(r.latencyMs)) · \(how)"
        }
    }
}

extension TailscaleStatus {
    public var onlinePeers: Int { peers.filter { $0.online == true }.count }
    public var directPeers: Int { peers.filter { $0.online == true && $0.path == .direct }.count }

    public var summary: String {
        state == .running ? L("运行中 · %@ 台在线", onlinePeers) : Labels.tailscaleState(state)
    }
}
