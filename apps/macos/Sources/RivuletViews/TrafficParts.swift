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
            if look == .overview {
                return OverviewPlot(slots: slots, size: size, scale: scale, selected: selected).draw(&context, size)
            }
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
}

/// Only mounted for the phone's live minute. Entering or leaving an inspection starts
/// a fresh plot, so the bar under the finger always agrees with the reading.
package struct LiveTrafficBars: View {
    let slots: [RatePoint?]
    let size: CGSize
    @Environment(\.displayScale) private var scale
    @State private var current: [RatePoint?]
    @State private var previous: [RatePoint?]?
    @State private var step = 0.0
    @State private var run = 0

    package init(slots: [RatePoint?], size: CGSize) {
        self.slots = slots
        self.size = size
        _current = State(initialValue: slots)
    }

    package var body: some View {
        OverviewPlot(slots: current, size: size, scale: scale, previous: previous, step: step)
            .id(run)
            .accessibilityHidden(true)
            .onChange(of: slots) { old, next in
                let slide = TrafficChart.advances(old, to: next)
                withAnimation(slide ? .timingCurve(0, 0, 0.2, 1, duration: 0.35) : nil) {
                    // A nil animation alone lets a slide already in flight finish on the new data.
                    if !slide, step > 0 { run += 1 }
                    previous = slide ? old : nil
                    current = next
                    // An early sample adds a column to the distance still on screen.
                    step = slide ? step + 1 : 0
                }
            }
    }
}

/// Keep both layouts outside the per-frame draw. Only the distance left to slide changes.
struct OverviewPlot: View, Animatable {
    let layout: TrafficChart.Layout
    let old: [Int: TrafficChart.Bar]
    let selected: Int?
    let gap: CGFloat
    let pitch: CGFloat
    let target: Double
    var animatableData: Double

    init(slots: [RatePoint?], size: CGSize, scale: CGFloat, selected: Int? = nil, previous: [RatePoint?]? = nil, step: Double = 0) {
        self.selected = selected
        gap = TrafficChart.overviewGap(slots.count)
        let width = size.width + gap
        pitch = width / CGFloat(max(slots.count, 1))
        func measure(_ points: [RatePoint?]) -> TrafficChart.Layout {
            TrafficChart.layout(points, width: width, height: size.height, scale: scale)
        }
        layout = measure(slots)
        old = previous.map { Dictionary(uniqueKeysWithValues: measure($0).bars.map { ($0.slot, $0) }) } ?? [:]
        target = step
        animatableData = step
    }

    var body: some View {
        Canvas { context, size in draw(&context, size) }
            .clipped()
    }

    func draw(_ context: inout GraphicsContext, _ size: CGSize) {
        var line = Path()
        line.move(to: CGPoint(x: 0, y: layout.zeroY))
        line.addLine(to: CGPoint(x: size.width, y: layout.zeroY))
        context.stroke(line, with: .color(.primary.opacity(0.115)), lineWidth: TrafficChart.lineWidth)
        if let selected {
            let column = CGRect(x: CGFloat(selected) * pitch - gap / 2, y: 0, width: pitch, height: size.height)
            context.fill(Path(roundedRect: column, cornerRadius: 2.5), with: .color(.primary.opacity(0.07)))
        }
        let strong = selected ?? layout.bars.last?.slot
        let other = selected == nil ? TrafficChart.overviewOlderOpacity : TrafficChart.dimmedOpacity
        let offset = max(0, target - animatableData)
        let remaining = min(1, offset)
        func drawBar(_ bar: TrafficChart.Bar, at slot: Int, from before: TrafficChart.Bar?) {
            let opacity = slot == strong ? 1 : other
            let x = (CGFloat(slot) + offset) * pitch
            func fill(_ rect: CGRect?, from start: CGRect?, down: Bool, color: Color) {
                guard let rect else { return }
                let height = rect.height + ((start?.height ?? rect.height) - rect.height) * remaining
                let y = down ? rect.maxY - height : rect.minY
                let r = CGRect(x: x, y: y, width: max(0.5, pitch - gap), height: height)
                context.fill(Path(roundedRect: r, cornerRadius: min(1.6, height / 3)), with: .color(color.opacity(opacity)))
            }
            fill(bar.down, from: before?.down, down: true, color: Theme.downBar)
            fill(bar.up, from: before?.up, down: false, color: Theme.upBar)
        }
        if offset > 0, let leaving = old[0] { drawBar(leaving, at: -1, from: nil) }
        for bar in layout.bars {
            drawBar(bar, at: bar.slot, from: old[bar.slot + 1])
        }
    }
}
