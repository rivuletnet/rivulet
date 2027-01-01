import RivuletControl
import RivuletKit
import SwiftUI

extension LinkKey.Axis {
    package var label: String {
        switch self {
        case .source: L("应用与来源")
        case .inlet: L("入口")
        case .rule: L("命中规则")
        case .group: L("策略组")
        case .exit: L("实际出口")
        case .host: L("目标")
        case .target: L("目标")
        case .site: TextTable.text(.objectKind, "site")
        case .network: TextTable.text(.objectKind, "network")
        case .failureStage: L("失败阶段")
        }
    }

    package var glyph: Glyph {
        switch self {
        case .source: "app.dashed"
        case .inlet: "arrow.down.forward.circle"
        case .rule: AppObject.rule.glyph
        case .group: AppObject.group.glyph
        case .exit: "arrow.up.forward.circle"
        case .host, .target, .site: AppObject.site.glyph
        case .network: AppObject.network.glyph
        case .failureStage: "exclamationmark.circle"
        }
    }
}

package struct LinkPinButton: View {
    let state: LinkInvestigation
    let points: [LinkPoint]

    package init(state: LinkInvestigation, points: [LinkPoint]) {
        self.state = state
        self.points = points
    }

    package var body: some View {
        let pinned = state.watches(points)
        Button { state.toggleWatch(points) } label: {
            Label(pinned ? L("取消固定") : L("固定"), systemImage: pinned ? "pin.fill" : "pin")
        }.help((pinned ? L("取消固定 ") : L("固定 ")) + points.map(\.title).joined(separator: " → "))
    }
}

/// A recorded app uses its installed icon. Other origins only carry their type.
package struct LinkIdentity: View {
    let point: LinkPoint
    let size: CGFloat

    package init(point: LinkPoint, size: CGFloat) {
        self.point = point
        self.size = size
    }

    package var body: some View {
        icon.frame(width: size, height: size).accessibilityHidden(true)
    }

    @ViewBuilder private var icon: some View {
        if case .site(let key) = point.id, ServiceLabel.isDomain(key) {
            SiteIconView(domain: key, name: point.title, size: size)
        } else {
            #if os(macOS)
            if case .source("app", let key) = point.id, Self.app(point) != nil { AppImage(app: key, size: size) } else { glyph }
            #else
            // The app is another device's, or its icon is out of reach.
            if point.id.axis == .source { SiteIconView(domain: nil, name: point.title, size: size) } else { glyph }
            #endif
        }
    }

    #if os(macOS)
    /// The icon of the app it is, when this Mac has it.
    @MainActor package static func app(_ point: LinkPoint) -> NSImage? {
        guard case .source("app", let key) = point.id else { return nil }
        return AppIdentities.shared.identity(key)?.icon
    }
    #endif

    private var glyph: some View {
        GlyphView(Self.glyph(point)).font(.system(size: size * 0.72, weight: .regular)).foregroundStyle(.secondary)
    }

    package static func glyph(_ point: LinkPoint) -> Glyph {
        if case .exit = point.id {
            return point.title == TextTable.text(.word, "mode.direct") ? "arrow.up.forward" : AppObject.node.glyph
        }
        guard case let .source(kind, key) = point.id else { return point.id.axis.glyph }
        switch FlowOriginKind(rawValue: kind) {
        case .app: return key.contains(".app") || key.hasPrefix("com.") ? "app" : "terminal"
        case .rivulet: return "water.waves"
        case .device: return "desktopcomputer"
        case .system: return key == "unknown" ? "ellipsis.circle" : "gearshape"
        default: return point.id.axis.glyph
        }
    }
}

package struct LinkStatus: View {
    let trace: LinkTrace

    package init(trace: LinkTrace) { self.trace = trace }

    package var body: some View {
        let words = Self.words(trace)
        let ending = Text(words.text).foregroundStyle(words.color)
        let text = trace.slow.map { Text("\(ending)\(Text(" · " + $0).foregroundStyle(Theme.reject))") } ?? ending
        switch trace.status {
        case .failed: text.help(trace.row.disconnect ?? trace.row.ending ?? L("失败"))
        case .rejected, .all: text
        case .active:
            HStack(spacing: 6) {
                Circle().fill(Theme.ok).frame(width: 6, height: 6)
                text
            }
        }
    }

    package static func words(_ trace: LinkTrace) -> (text: String, color: Color) {
        switch trace.status {
        case .failed: (FlowFacts.failureWords(trace.row, direct: trace.direct), trace.trouble == nil ? Theme.t2 : Theme.danger)
        case .rejected: (L("已拦截"), Theme.reject)
        case .active: (trace.row.resultLabel, Theme.t2)
        case .all where trace.row.fellBack: (trace.row.fallback, Theme.t3)
        case .all: (trace.row.ending ?? L("已结束"), Theme.t3)
        }
    }
}

/// Transport is the fallback. A port number alone is not a protocol observation.
package struct LinkProtocol: View {
    let row: FlowRow

    package init(row: FlowRow) { self.row = row }

    package var body: some View {
        let label = Self.label(row), tint = Self.tint(label)
        Text(label).font(.system(size: 10, weight: .semibold, design: .rounded))
            .foregroundStyle(tint)
            .padding(.horizontal, 5).frame(height: 16)
            .background(tint.opacity(0.13), in: RoundedRectangle(cornerRadius: 4, style: .continuous))
            .lineLimit(1).minimumScaleFactor(0.88).help(row.kindLine)
    }

    package static func label(_ row: FlowRow) -> String { (row.sniff?.protocol ?? row.network.rawValue).uppercased() }

    package static func tint(_ label: String) -> Color {
        switch label {
        case "TLS": Theme.upText
        case "TCP", "HTTP": Theme.downText
        case "QUIC": Theme.reject
        case "UDP": Theme.legLocal
        default: Theme.t3
        }
    }
}
