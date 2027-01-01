import Foundation
import RivuletControl

/// The words and choices of the insight page's 连接 half: who started a connection, where
/// it went, its way out, and which connections show.
public enum InsightConnections {
    /// Which connections count: the toolbar's 全部、活动、失败、拦截.
    public enum Show: String, CaseIterable, Sendable {
        case all, active, failed, rejected

        public var title: String {
            switch self {
            case .all: L("全部")
            case .active: L("活动")
            case .failed: L("失败")
            case .rejected: L("拦截")
            }
        }

        public func admits(_ r: FlowRow) -> Bool {
            switch self {
            case .all: true
            case .active: r.kind == .active
            case .failed: InsightConnections.failed(r)
            case .rejected: r.kind == .rejected && !r.fellBack || InsightConnections.blocked(r)
            }
        }
    }

    // MARK: Naming

    /// An origin in words: an app's own name when `appName` knows it, a process, a device's
    /// address, what the kernel itself was doing.
    public static func name(_ o: FlowOrigin, appName: (String) -> String? = { _ in nil }) -> String {
        switch o.kind {
        case .app: appName(o.key) ?? o.name ?? o.key
        case .system: o.key == "unknown" ? L("未知进程") : o.key
        case .device: o.key
        case .local: TextTable.text(.objectKind, "device")
        case .rivulet: "Rivulet · " + purpose(o.key)
        case .unknown: o.key
        }
    }

    /// What the kernel's own connections were for (`origin.key` of `rivulet`).
    public static func purpose(_ key: String) -> String {
        switch key {
        case "endpoints": L("网络端点")
        case "icons": L("网站图标")
        case "subscriptions": TextTable.text(.objectKind, "subscription")
        case "rule_sets": TextTable.text(.objectKind, "rule_set")
        case "diagnostics": L("测速和诊断")
        case "dns": "DNS"
        case "nodes": L("节点连接")
        case "other": L("其他")
        default: key
        }
    }

    /// A target in words: the site, a Tailscale device's name, 局域网, an address.
    public static func name(_ t: FlowTarget) -> String {
        switch t.kind {
        case .domain, .address: t.key
        case .peer: t.name ?? t.key
        case .lan: TextTable.text(.word, "link_path.lan")
        case .unknown: t.key
        }
    }

    /// Whether an ended connection failed on the way. One its own app gave up did not
    /// (`FlowRow.failure`): browsers do that all the time.
    public static func failed(_ r: FlowRow) -> Bool {
        r.kind == .ended && (r.timing?.failedStage != nil || r.failure != nil)
    }

    /// Whether the DNS server blocks its name, as one that filters advertisements does. Then
    /// nothing failed.
    public static func blocked(_ r: FlowRow) -> Bool {
        r.kind == .ended && r.endCode == .dnsBlocked
    }

    /// What the app was made to do instead of QUIC.
    public static var fallback: String { TextTable.text(.action, "refuse_quic") }

    // MARK: The way out

    /// The way out a row names: the node, 直连, the endpoint; 拦截 for a refused one.
    public static func exit(_ r: FlowRow, role: Catalog.Role?) -> String {
        if !r.hasExit || role == .block { return L("拦截") }
        return r.outbound.isEmpty ? L("未路由") : Labels.outbound(r.outbound)
    }
}
