import Foundation
import RivuletControl

/// What the home page and the menu bar derive from the kernel's numbers.
public enum HomeData {
    public struct Share: Equatable, Sendable {
        public var proxied: UInt64 = 0
        public var direct: UInt64 = 0
        public var total: UInt64 { proxied + direct }
        /// The proxied share, 0…1; nil before any traffic.
        public var proxiedFraction: Double? { total == 0 ? nil : Double(proxied) / Double(total) }
    }

    /// Bytes since the kernel started that went direct, and through everything else.
    public static func share(_ outbounds: [OutboundStats], roles: [String: Catalog.Role]) -> Share {
        var s = Share()
        for o in outbounds {
            let bytes = o.downloadedBytes + o.uploadedBytes
            if roles[o.name] == .direct { s.direct += bytes } else { s.proxied += bytes }
        }
        return s
    }

    /// Where the bytes went since the kernel started: through proxies (nodes and groups),
    /// direct, or into a mesh network (endpoints such as Tailscale), and the proxy nodes
    /// by bytes, the first `nodes` of them and the rest summed.
    public struct Destinations: Equatable, Sendable {
        public var proxy: UInt64 = 0
        public var direct: UInt64 = 0
        public var mesh: UInt64 = 0
        public var unknown: UInt64 = 0
        public var nodes: [OutboundTotal] = []
        public var otherNodes = 0
        public var otherBytes: UInt64 = 0
        public var total: UInt64 { proxy + direct + mesh + unknown }
    }

    public static func destinations(_ outbounds: [OutboundStats], roles: [String: Catalog.Role], nodes shown: Int = 4) -> Destinations {
        var d = Destinations()
        var nodes: [OutboundTotal] = []
        for o in outbounds {
            let bytes = o.downloadedBytes + o.uploadedBytes
            guard bytes > 0 else { continue }
            switch roles[o.name] {
            case .direct?: d.direct += bytes
            case .endpoint?: d.mesh += bytes
            case .block?: break
            default:
                d.proxy += bytes
                nodes.append(OutboundTotal(name: o.name, bytes: bytes, direct: false))
            }
        }
        nodes.sort { $0.bytes > $1.bytes }
        d.nodes = Array(nodes.prefix(shown))
        d.otherNodes = max(0, nodes.count - shown)
        d.otherBytes = nodes.dropFirst(shown).reduce(0) { $0 + $1.bytes }
        return d
    }

    /// A share in whole percent, `<1%` for a sliver that is not nothing.
    public static func percent(_ part: UInt64, of total: UInt64) -> String {
        guard total > 0 else { return "—" }
        let f = Double(part) / Double(total) * 100
        if part > 0 && f < 1 { return "<1%" }
        return "\(Int(f.rounded()))%"
    }

    public struct OutboundTotal: Equatable, Sendable, Identifiable {
        public var name: String
        public var bytes: UInt64
        public var direct: Bool
        public var id: String { name }
    }

    /// Per-outbound counts may overlap or omit connections without an outbound. What the
    /// configuration does not name is a node of a subscription, as in ``destinations``.
    /// `separator` puts each share on its own line where the tile is narrow; `named` says first
    /// what they are shares by.
    public static func activeCaption(
        _ outbounds: [OutboundStats], roles: [String: Catalog.Role], separator: String = " · ", named: Bool = true
    ) -> String {
        var counts: [String: UInt64] = [:]
        for o in outbounds where o.activeFlows > 0 {
            let label: String = switch roles[o.name] {
            case .direct?: TextTable.text(.word, "mode.direct")
            case .endpoint?: L("组网")
            case .block?: L("阻断")
            case .node?, .group?, nil: L("代理")
            }
            counts[label, default: 0] += o.activeFlows
        }
        let parts = [L("代理"), TextTable.text(.word, "mode.direct"), L("组网"), L("阻断")].compactMap { label in
            counts[label].map { "\(label) \($0)" }
        }
        return parts.isEmpty ? L("暂无出口计数") : (named ? L("按出口 ") : "") + parts.joined(separator: separator)
    }

    /// The latency tile's caption: the node, when it was tested, and the next group's
    /// result, as `tokyo-naive · 2 分钟前 · UDP 71 ms`.
    public static func latencyCaption(
        node: String?, result: LatencyResult?, others: [(group: String, result: LatencyResult?)], now: Date
    ) -> String {
        var parts = [node ?? "—"]
        parts.append(result.map { Format.ago($0.testedAtMs, now: now) } ?? L("还没有测过"))
        for o in others { parts.append("\(o.group) \(LatencyText.short(o.result))") }
        return parts.joined(separator: " · ")
    }

    /// Bytes per outbound since the kernel started, most first; unused ones are left out.
    public static func perOutbound(_ outbounds: [OutboundStats], roles: [String: Catalog.Role]) -> [OutboundTotal] {
        outbounds.map { OutboundTotal(name: $0.name, bytes: $0.downloadedBytes + $0.uploadedBytes, direct: roles[$0.name] == .direct) }
            .filter { $0.bytes > 0 }
            .sorted { $0.bytes > $1.bytes }
    }

    /// `3 小时 12 分`, `5 分钟`, `2 天 3 小时`.
    public static func uptime(since ms: UInt64, now: Date) -> String {
        let s = Int(max(0, now.timeIntervalSince1970 - Double(ms) / 1000))
        if s < 60 { return L("不到 1 分钟") }
        if s < 3600 { return L("%@ 分钟", s / 60) }
        if s < 86400 { return L("%@ 小时 %@ 分", s / 3600, s % 3600 / 60) }
        return L("%@ 天 %@ 小时", s / 86400, s % 86400 / 3600)
    }
}

extension Labels {
    /// What an outbound is called wherever the app names one: the two every configuration has
    /// in words, any other by the name it was given.
    public static func outbound(_ tag: String) -> String {
        switch tag {
        case "direct": TextTable.text(.word, "mode.direct")
        case "block": L("拦截")
        default: tag
        }
    }

    /// `媒体组`, `Proxy 组`: a group's name where it stands among other things.
    public static func asGroup(_ tag: String) -> String {
        if RivuletLanguage.current == .zh {
            if tag.hasSuffix("组") { return tag }
            if tag.last?.isASCII != true { return L("%@组", tag) }
        }
        return L("%@ 组", tag)
    }
}

extension Attention {
    /// The kernel's items that need the user (`attention.list`, level `needs_you`) as they
    /// come, with the kernel's buttons; then what only the app knows: capture that does not
    /// match when no item says so, and the provider's first download.
    public static func items(
        _ held: [AttentionItem], capture: CaptureLook?, managed: ManagedStatus?, networkName: (String) -> String? = { _ in nil }
    ) -> [Attention] {
        var out = held.filter { $0.conclusionLevel == .needsYou }.map { of($0, networkName) }
        let captureHeld = held.contains { if case .captureExternal = $0.payload { true } else { false } }
        if let c = capture, !c.matches, !captureHeld {
            out.append(Attention(id: "capture", tone: .problem, text: "\(c.mismatched) \(c.tag ?? L("不一致"))", actions: [.restoreCapture]))
        }
        if let m = managed, m.pending != nil {
            out.append(Attention(id: "managed", tone: .waiting, text: L("%@ 首次下载中", ConfigText.provider(m)), actions: []))
        }
        return out
    }

    /// The kernel's items that only tell why (`tells_why`).
    static func reasons(_ held: [AttentionItem], networkName: (String) -> String?) -> [Attention] {
        held.filter { $0.conclusionLevel == .tellsWhy }.map { of($0, networkName) }
    }

    private static func of(_ item: AttentionItem, _ networkName: (String) -> String?) -> Attention {
        let waiting = item.level == .headsUp || item.level == .diagnosis
        let words = AttentionWords.of(item)
        return Attention(
            id: item.key, tone: waiting ? .waiting : .problem, text: words.title(networkName: networkName),
            detail: words.figures, actions: Attention.Action.of(item))
    }
}
