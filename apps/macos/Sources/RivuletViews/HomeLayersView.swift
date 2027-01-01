import RivuletControl
import RivuletKit
import SwiftUI

/// Where tapping a layer leads: what is known of the node or service tapped, else 发现.
public enum HomeLayer {
    case network, nodes, services, recent

    @MainActor
    public func open(_ model: WindowModel, name: String? = nil) {
        let network = model.store.info?.network?.id
        switch self {
        case .recent: model.showDiscoveries()
        case .network: model.showDiscoveries(network: network)
        case .nodes: name.map { model.openInsight(.init(.node, $0)) } ?? model.showDiscoveries(network: network)
        case .services: name.map { model.openInsight(.init(.service, $0)) } ?? model.showDiscoveries(network: network)
        }
    }
}

// MARK: - Network

/// A network's kind as a symbol.
public enum NetworkSymbol {
    public static func of(_ kind: NetworkKind?) -> Glyph {
        switch kind {
        case .wired?: "cable.connector"
        case .cellular?: "antenna.radiowaves.left.and.right"
        default: AppObject.network.glyph
        }
    }
}

/// `IPv6` with a dot: green when it works, grey when no flow went that way; unreachable
/// is the problem's dot and words (a ring when remembered from an earlier visit).
public struct FamilyMark: View {
    let label: String
    let family: HomeLayers.Family

    public init(label: String, family: HomeLayers.Family) {
        self.label = label
        self.family = family
    }

    public var body: some View {
        HStack(spacing: 5) {
            switch family {
            case .ok:
                Circle().fill(Theme.ok).frame(width: 6, height: 6)
                Text(label).foregroundStyle(Theme.t2)
            case .unreachable(let remembered):
                if remembered {
                    Circle().strokeBorder(Theme.reject, lineWidth: 1.5).frame(width: 7, height: 7)
                } else {
                    StateDot()
                }
                Text(L("%@ 不通", label)).foregroundStyle(Theme.reject)
            case .unused, .handled:
                Circle().fill(Theme.t4.opacity(0.5)).frame(width: 6, height: 6)
                Text(label).foregroundStyle(Theme.t3)
            }
        }
        .font(HomeMetrics.compact ? .caption.weight(.medium) : .system(size: HomeMetrics.small, weight: .medium))
        .fixedSize()
        .help(help)
    }

    private var help: String {
        switch family {
        case .ok: L("%@ 可用", label)
        case .unreachable(true): L("%@ 不通（这个网络上次得出的结论）", label)
        case .unreachable(false): L("%@ 不通", label)
        case .unused: L("最近没有 %@ 连接", label)
        case .handled: L("%@ 不通，已改走别的", label)
        }
    }
}

// MARK: - Nodes

// MARK: - Parts

/// The same leading column for section headings and phone statistics.
public struct LayerIcon: View {
    static let size: CGFloat = 18
    static let spacing: CGFloat = 6
    let glyph: Glyph
    @Environment(\.inHomeModule) private var home

    public init(_ glyph: Glyph) { self.glyph = glyph }

    public var body: some View {
        GlyphView(glyph, drawn: 17)
            .font(.system(size: HomeMetrics.compact ? 14 : 12.5, weight: .medium))
            .symbolRenderingMode(.monochrome)
            .foregroundStyle(home ? Theme.downText : Theme.t3)
            .frame(width: Self.size, height: Self.size)
            .accessibilityHidden(true)
    }
}

/// Every card's title: its symbol in a column of its own, then the name.
public struct LayerTitle: View {
    let text: String
    let glyph: Glyph
    let detail: String?
    public static let indent = LayerIcon.size + LayerIcon.spacing

    @Environment(\.inHomeModule) private var home
    @Environment(\.inInspector) private var inspector

    public init(_ text: String, symbol glyph: Glyph, detail: String? = nil) {
        self.text = text
        self.glyph = glyph
        self.detail = detail
    }

    public var body: some View {
        HStack(spacing: LayerIcon.spacing) {
            if !inspector { LayerIcon(glyph) }
            Text(text)
                .font(HomeMetrics.compact ? .headline : .system(size: inspector ? 12.5 : 15, weight: .semibold))
                .foregroundStyle(home ? Theme.t1 : Theme.t2)
                .fixedSize(horizontal: !home, vertical: home)
                .accessibilityAddTraits(home ? .isHeader : [])
            if let detail {
                if home { Spacer(minLength: 0) }
                Text(detail).font(HomeMetrics.compact ? .caption : .system(size: 12)).foregroundStyle(Theme.t3)
                    .fixedSize(horizontal: false, vertical: true)
            }
        }
        .frame(minHeight: inspector ? 20 : nil)
        .symbolRenderingMode(.monochrome)
    }
}

/// A home card, opening its page when tapped when `open` is given. Problems are marked
/// inside it, where they are.
public struct LayerCard<Content: View>: View {
    @Environment(\.inHomeModule) private var grouped
    @Environment(\.inInspector) private var inspector
    var open: (() -> Void)?
    @ViewBuilder var content: Content

    public init(open: (() -> Void)? = nil, @ViewBuilder content: () -> Content) {
        self.open = open
        self.content = content()
    }

    public var body: some View {
        if inspector {
            VStack(alignment: .leading, spacing: 8) { content }.frame(maxWidth: .infinity, alignment: .topLeading)
        } else if grouped, open == nil {
            VStack(alignment: .leading, spacing: 10) { content }.homeModule()
        } else {
            standardCard
        }
    }

    @ViewBuilder private var standardCard: some View {
        #if os(iOS)
        // As the list's rows below it.
        let shape = RoundedRectangle(cornerRadius: 26, style: .continuous)
        #else
        let shape = RoundedRectangle(cornerRadius: 14, style: .continuous)
        #endif
        let inside = VStack(alignment: .leading, spacing: 10) { content }
            .padding(.horizontal, 16).padding(.vertical, 14)
            .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .topLeading)
        #if os(iOS)
        let card = inside.background { WorkspaceRow().clipShape(shape) }
        #else
        let card = inside
            .background(Theme.raised, in: shape)
            .overlay(shape.strokeBorder(Theme.line, lineWidth: 0.5))
            .shadow(color: Theme.shadow.opacity(0.04), radius: 2, y: 1)
        #endif
        if let open {
            card.contentShape(shape).onTapGesture(perform: open)
        } else {
            card
        }
    }
}

/// A card's figure: semibold monospaced digits; a problem's dot before it and its colour.
public struct Figure: View {
    let value: String
    var problem = false

    public init(value: String, problem: Bool = false) {
        self.value = value
        self.problem = problem
    }

    public var body: some View {
        HStack(spacing: 5) {
            if problem { StateDot() }
            Text(value).font(HomeMetrics.compact ? .title3.weight(.semibold).monospacedDigit() : .system(size: HomeMetrics.figure, weight: .semibold).monospacedDigit())
                .foregroundStyle(problem ? Theme.reject : Theme.t1)
                .lineLimit(1)
        }
    }
}

/// The problem's small dot.
public struct StateDot: View {
    public init() {}

    public var body: some View {
        Circle().fill(Theme.reject).frame(width: 5, height: 5)
    }
}

public enum HomeLayersFormat {
    public static func percent(_ f: Double) -> String {
        f >= 0.995 ? "100%" : f < 0.01 ? "<1%" : "\(Int((f * 100).rounded()))%"
    }
}
