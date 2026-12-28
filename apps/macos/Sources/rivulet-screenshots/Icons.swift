import RivuletKit
import RivuletUI
@testable import RivuletViews
import SwiftUI

/// Every thing the apps show in more than one place, and its glyph as each place gives it.
@MainActor
struct IconTable: View {
    private static let places = ["页面", "通知", "日志", "连接", "11 pt", "14 pt", "20 pt"]
    private static let sizes: [CGFloat] = [11, 14, 20]

    private func glyphs(_ object: AppObject) -> [Glyph?] {
        let page: Page? =
            switch object {
            case .home: .overview
            case .node: .nodes
            case .rule: .rules
            case .config: .config
            case .insight: .insight
            case .log: .logs
            case .tailscale: .tailscale
            case .wireguard: .wireguard
            case .settings: .settings
            default: nil
            }
        let topic: NotificationTopic? =
            switch object {
            case .node: .nodes
            case .network: .network
            case .capture: .capture
            case .subscription: .subscriptions
            case .ruleSet: .ruleSets
            case .tailscale: .tailscale
            case .looking: .devices
            default: nil
            }
        let kind: LogEvent.Kind? =
            switch object {
            case .config: .config
            case .node: .node
            case .ruleSet: .ruleSet
            case .tailscale: .tailscale
            case .dns: .dns
            default: nil
            }
        let axis: LinkKey.Axis? =
            switch object {
            case .rule: .rule
            case .group: .group
            case .site: .site
            case .network: .network
            default: nil
            }
        return [page?.glyph, topic?.glyph, kind?.glyph, axis?.glyph]
    }

    private func name(_ object: AppObject) -> String {
        switch object {
        case .home: "首页"
        case .node: TextTable.text(.objectKind, "node")
        case .group: "策略组"
        case .rule: TextTable.text(.word, "mode.rule")
        case .ruleSet: TextTable.text(.objectKind, "rule_set")
        case .subscription: TextTable.text(.objectKind, "subscription")
        case .config: "配置"
        case .followedConfig: "跟随的配置"
        case .insight: "洞察"
        case .log: "日志"
        case .tailscale: "Tailscale"
        case .wireguard: "WireGuard"
        case .endpoint: TextTable.text(.objectKind, "endpoint")
        case .device: "设备"
        case .dns: "DNS"
        case .site: "网站、出口节点"
        case .looking: TextTable.text(.message, "link_may_look")
        case .update: TextTable.text(.message, "update.ready")
        case .capture: "接管"
        case .settings: "设置"
        case .notifications: "通知"
        case .network: TextTable.text(.objectKind, "network")
        }
    }

    var body: some View {
        Grid(alignment: .center, horizontalSpacing: 26, verticalSpacing: 9) {
            GridRow {
                Text("")
                ForEach(Self.places, id: \.self) { Text($0).font(.system(size: 12)).foregroundStyle(.secondary) }
            }
            ForEach(AppObject.allCases, id: \.self) { object in
                GridRow {
                    Text(name(object)).font(.system(size: 13)).gridColumnAlignment(.leading)
                    ForEach(Array(glyphs(object).enumerated()), id: \.offset) { _, glyph in
                        if let glyph { GlyphView(glyph).font(.system(size: 17)).frame(width: 30, height: 22) } else { Text("·").foregroundStyle(.quaternary) }
                    }
                    ForEach(Self.sizes, id: \.self) { GlyphView(object).font(.system(size: $0)).frame(width: 30, height: 22) }
                }
            }
        }
        .padding(24)
    }
}
