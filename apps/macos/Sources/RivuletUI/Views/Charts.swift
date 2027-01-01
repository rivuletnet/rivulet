import SwiftUI

/// Inspect the last minute from the traffic the store already has. Readouts
/// return to the live rate on leaving the chart, or over a gap in the series.
struct PopoverSpeed: View {
    let store: KernelStore
    let inspect: () -> Void
    @State private var hovered: Int?

    var body: some View {
        let now = Date()
        let nowMs = UInt64(now.timeIntervalSince1970 * 1000)
        let seconds = store.seconds.map { Traffic.rate($0, now: nowMs) }
        let slots = Traffic.slots(seconds, range: .minute, now: now.addingTimeInterval(-1))
        let point = hovered.flatMap { slots.indices.contains($0) ? slots[$0] : nil }
        let rate = point ?? seconds.last
        let shape = RoundedRectangle(cornerRadius: 14, style: .continuous)
        Button(action: inspect) {
            VStack(spacing: 9) {
                HStack(spacing: 8) {
                    SpeedFigure(label: TextTable.text(.word, "side.download"), symbol: "arrow.down", color: Theme.downText, value: rate?.down)
                    SpeedFigure(label: TextTable.text(.word, "side.upload"), symbol: "arrow.up", color: Theme.upText, value: rate?.up)
                }
                GeometryReader { geo in
                    TrafficBars(slots: slots, selected: point == nil ? nil : hovered)
                        .contentShape(Rectangle())
                        .onContinuousHover { phase in
                            switch phase {
                            case .active(let p):
                                guard geo.size.width > 0 else { return }
                                let x = min(1, max(0, p.x / geo.size.width))
                                let slot = min(slots.count - 1, Int(x * CGFloat(slots.count)))
                                if slot != hovered { hovered = slot }
                            case .ended: hovered = nil
                            }
                        }
                }
                .frame(height: 40)
                HStack(spacing: 4) {
                    Text(point.map { Format.clock($0.t) } ?? L("最近 1 分钟")).monospacedDigit()
                    Spacer()
                    Text(Page.insight.title)
                    Image(systemName: "chevron.right").font(.system(size: 9, weight: .medium))
                }
                .font(.system(size: 11)).foregroundStyle(.secondary)
            }
            .padding(.horizontal, 13).padding(.vertical, 11)
            .background(LinearGradient(colors: [Theme.trafficWashDown, Theme.trafficWashUp],
                                       startPoint: .topLeading, endPoint: .bottomTrailing), in: shape)
            .overlay(shape.strokeBorder(Theme.line, lineWidth: 0.5))
            .contentShape(shape)
        }
        .buttonStyle(.plain).help(L("打开洞察"))
    }
}
