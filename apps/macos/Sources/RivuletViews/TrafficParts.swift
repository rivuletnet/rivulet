import RivuletKit
import SwiftUI

/// The traffic chart's bars as `TrafficChart` lays them out: download over the zero line,
/// upload in the band under it. The newest bar is solid, or the `selected` one while there
/// is one, the others dimmed. The Mac's home page draws the same figures with layers.
public struct TrafficBars: View {
    /// `overview` has the home page's wider gaps, round corners and lighter older bars.
    public enum Look: Sendable { case dense, overview }
    let look: Look
    let slots: [RatePoint?]
    let selected: Int?
    /// Clip the few slots far above the rest (``TrafficChart/clippedTop(_:)``).
    let clip: Bool
    @Environment(\.displayScale) private var scale

    public init(slots: [RatePoint?], selected: Int? = nil, clip: Bool = false, look: Look = .dense) {
        self.look = look
        self.slots = slots
        self.selected = selected
        self.clip = clip
    }

    public var body: some View {
        Canvas { context, size in
            if look == .overview { return overview(&context, size) }
            let layout = TrafficChart.layout(slots, width: size.width, height: size.height, scale: Double(scale), clip: clip)
            var line = Path()
            line.move(to: CGPoint(x: 0, y: layout.zeroY))
            line.addLine(to: CGPoint(x: size.width, y: layout.zeroY))
            context.stroke(line, with: .color(Theme.t4.opacity(TrafficChart.lineOpacity)), lineWidth: TrafficChart.lineWidth)
            let strong = selected ?? layout.bars.last?.slot
            let other = selected == nil ? TrafficChart.olderOpacity : TrafficChart.dimmedOpacity
            for bar in layout.bars {
                let opacity = bar.slot == strong ? 1 : other
                func shade(_ color: Color, edge: CGFloat) -> GraphicsContext.Shading {
                    .linearGradient(
                        Gradient(colors: [color.opacity(opacity * 0.55), color.opacity(opacity)]),
                        startPoint: CGPoint(x: 0, y: layout.zeroY), endPoint: CGPoint(x: 0, y: edge))
                }
                for r in [bar.down, bar.downTip].compactMap({ $0 }) { context.fill(Path(r), with: shade(Theme.downBar, edge: 0)) }
                for r in [bar.up, bar.upTip].compactMap({ $0 }) { context.fill(Path(r), with: shade(Theme.upBar, edge: size.height)) }
            }
        }
        .accessibilityHidden(true)
    }

    /// The home page's chart, as the Mac's layers draw it (`TrafficHistoryView`).
    private func overview(_ context: inout GraphicsContext, _ size: CGSize) {
        let gap = TrafficChart.overviewGap(slots.count)
        let layout = TrafficChart.layout(slots, width: size.width + gap, height: size.height, scale: Double(scale))
        let step = (size.width + gap) / CGFloat(max(slots.count, 1))
        var line = Path()
        line.move(to: CGPoint(x: 0, y: layout.zeroY))
        line.addLine(to: CGPoint(x: size.width, y: layout.zeroY))
        context.stroke(line, with: .color(.primary.opacity(0.115)), lineWidth: TrafficChart.lineWidth)
        if let selected {
            let column = CGRect(x: CGFloat(selected) * step - gap / 2, y: 0, width: step, height: size.height)
            context.fill(Path(roundedRect: column, cornerRadius: 2.5), with: .color(.primary.opacity(0.07)))
        }
        let strong = selected ?? layout.bars.last?.slot
        let other = selected == nil ? TrafficChart.overviewOlderOpacity : TrafficChart.dimmedOpacity
        for bar in layout.bars {
            let opacity = bar.slot == strong ? 1 : other
            for (rect, color) in [(bar.down, Theme.downBar), (bar.up, Theme.upBar)] {
                guard var rect else { continue }
                rect.origin.x = CGFloat(bar.slot) * step
                rect.size.width = max(0.5, step - gap)
                context.fill(Path(roundedRect: rect, cornerRadius: min(1.6, rect.height / 3)), with: .color(color.opacity(opacity)))
            }
        }
    }
}
