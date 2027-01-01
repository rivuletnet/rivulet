import RivuletControl
import RivuletKit
import SwiftUI

/// An index into the visible events. Drags keep the surrounding log lines on screen.
package struct LogNavigator: View {
    let index: LogIndex
    let total: Int
    let selected: UInt64?
    let jump: (LogIndex.Mark) -> Void
    @State private var hover: CGFloat?

    package init(index: LogIndex, total: Int, selected: UInt64?, jump: @escaping (LogIndex.Mark) -> Void) {
        self.index = index
        self.total = total
        self.selected = selected
        self.jump = jump
    }

    package var body: some View {
        HStack(spacing: HomeMetrics.compact ? 12 : 18) {
            locate(.error, count: index.errors, icon: "xmark.circle.fill")
            locate(.warn, count: index.warnings, icon: "exclamationmark.triangle.fill")
            GeometryReader { g in
                let marks = index.columns(limit: max(1, Int(g.size.width / 4)), selected: selected)
                let w = g.size.width / CGFloat(max(marks.count, 1))
                let focused = hover.flatMap { hit($0, width: w, marks: marks) }
                Canvas { context, size in
                    for (i, mark) in marks.enumerated() {
                        let active = mark.id == selected || mark.id == focused?.id
                        let severity = LogTint.of(mark.level)
                        let height: CGFloat = active ? 24 : (severity == nil ? 6 : (mark.level == .error ? 18 : 13))
                        let width = min(8, max(1, w - 2))
                        let rect = CGRect(x: w * (CGFloat(i) + 0.5) - width / 2, y: (size.height - height) / 2,
                                          width: width, height: height)
                        let color = severity ?? (active ? Theme.accent : Theme.t4.opacity(0.36))
                        context.fill(Path(roundedRect: rect, cornerRadius: min(2, width * 0.5)), with: .color(color))
                    }
                }
                .contentShape(Rectangle())
                #if os(macOS)
                .onContinuousHover { phase in
                    switch phase {
                    case .active(let point): hover = point.x
                    case .ended: hover = nil
                    }
                }
                #endif
                .gesture(DragGesture(minimumDistance: 0).onChanged { drag in
                    #if os(iOS)
                    hover = drag.location.x
                    #endif
                    if let mark = hit(drag.location.x, width: w, marks: marks), mark.id != selected { jump(mark) }
                }
                #if os(iOS)
                .onEnded { _ in hover = nil }
                #endif
                )
                .overlay(alignment: .topLeading) {
                    if let focused, let hover {
                        Text(Format.clock(focused.time)).monospacedDigit().font(.caption)
                            .frame(width: 76, height: 24)
                            .background(.regularMaterial, in: Capsule())
                            .offset(x: min(max(0, hover - 38), max(0, g.size.width - 76)), y: -28)
                            .allowsHitTesting(false)
                    }
                }
                .accessibilityElement()
                .accessibilityLabel(L("按日志顺序定位"))
                .accessibilityAdjustableAction { direction in
                    guard !marks.isEmpty else { return }
                    let offset = marks.firstIndex { $0.id == selected } ?? marks.count - 1
                    jump(marks[max(0, min(marks.count - 1, offset + (direction == .increment ? 1 : -1)))])
                }
            }
            .frame(minWidth: 74).frame(height: 28)
            Text(L("%@ 条", total)).foregroundStyle(Theme.t3).monospacedDigit().fixedSize()
        }
        .font(.overview(12, .footnote))
        #if os(macOS)
        .padding(.horizontal, 18).padding(.vertical, 7)
        .background(.bar)
        #else
        // One line: past this size the strip would have no width left.
        .dynamicTypeSize(...DynamicTypeSize.xLarge)
        #endif
    }

    private func hit(_ x: CGFloat, width: CGFloat, marks: [LogIndex.Mark]) -> LogIndex.Mark? {
        guard width > 0, !marks.isEmpty else { return nil }
        return marks[max(0, min(marks.count - 1, Int(x / width)))]
    }

    private func locate(_ level: LogLevel, count: Int, icon: String) -> some View {
        let title = LogBuffer.label(level)
        return Button {
            if let mark = index.previous(level, before: selected) { jump(mark) }
        } label: {
            HStack(spacing: 5) {
                Image(systemName: icon).foregroundStyle(count == 0 ? Theme.t4 : LogTint.of(level) ?? Theme.t3)
                Text("\(title) \(count)").monospacedDigit()
            }
            .fixedSize().frame(height: HomeMetrics.compact ? 36 : 24).contentShape(Rectangle())
        }
        .buttonStyle(OverviewButtonStyle()).disabled(count == 0)
        .help(L("定位上一处%@", title)).accessibilityHint(L("暂停并定位上一处%@", title))
    }
}
