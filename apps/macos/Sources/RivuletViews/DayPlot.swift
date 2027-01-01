import RivuletControl
import RivuletKit
import SwiftUI

/// The traffic over time, downloads above the line and uploads below it. The stretches with
/// a problem stand out and are named; one bar can be chosen.
package struct DayPlot: View {
    let window: WindowModel
    let report: DiscoveryReport
    /// The bar under the pointer.
    let hover: Int?
    /// The bar chosen, by its start.
    let opened: UInt64?
    /// The others are quiet while one is chosen. A problem has a page of its own there, and leaves
    /// the bars as they are.
    let picking: Bool
    let open: (InsightProblem) -> Void

    package init(window: WindowModel, report: DiscoveryReport, hover: Int? = nil, opened: UInt64?, picking: Bool = false,
                 open: @escaping (InsightProblem) -> Void) {
        self.window = window
        self.report = report
        self.hover = hover
        self.opened = opened
        self.picking = picking
        self.open = open
    }

    private var bars: [InsightBar] { report.overview?.bars ?? [] }

    package var body: some View {
        GeometryReader { area in
            // One comes over the other where the page animates the change (`Look`).
            ZStack {
                if bars.isEmpty {
                    Group {
                        if let error = report.unavailable { Text(error) }
                        else if report.overview != nil { Text(L("没有记录")) }
                        // The bar above says so when there is no kernel to ask.
                        else if window.store.status.isOpen { ProgressView().controlSize(.small) }
                    }.font(.callout).foregroundStyle(Theme.t3).frame(maxWidth: .infinity, maxHeight: .infinity)
                } else {
                    chart(area.size).id(Look(report, picked: picked)).transition(.over)
                }
            }
        }
    }

    /// What a chart is of. Another one is another picture; the same one only moves on with time.
    package struct Look: Hashable {
        package let bar: UInt64?
        let picked: Bool

        @MainActor package init(_ report: DiscoveryReport, picked: Bool) {
            bar = report.overview?.bars.first?.durationMs
            self.picked = picked
        }
    }

    private var picked: Bool { picking && bars.contains { $0.startMs == opened } }

    package struct Layout {
        let step, bar, zero, scale: CGFloat
        var tops: [CGFloat] = []

        /// Both directions share one scale. Uploads hang below the line and always have some room.
        package init(_ bars: [InsightBar], _ size: CGSize) {
            step = size.width / CGFloat(max(1, bars.count))
            bar = max(1, step - min(3, step * 0.22))
            let down = CGFloat(bars.map(\.downloadedBytes).max() ?? 0), up = CGFloat(bars.map(\.uploadedBytes).max() ?? 0)
            // The names stand above the highest bar.
            let room = max(20, size.height - 20)
            let below = down + up > 0 ? min(room * 0.6, max(10, room * up / (down + up))) : 10
            scale = min((room - below) / max(1, down), (below - 2) / max(1, up))
            zero = size.height - below
            tops = bars.map { zero - Self.height($0.downloadedBytes, scale) }
        }

        /// Nothing stands where nothing moved, or nothing was watching yet.
        static func height(_ bytes: UInt64, _ scale: CGFloat) -> CGFloat { bytes == 0 ? 0 : max(1.5, CGFloat(bytes) * scale) }
        func x(_ index: Int) -> CGFloat { step * CGFloat(index) + (step - bar) / 2 }

        /// The bar at `x`, none beside them.
        package func index(_ x: CGFloat) -> Int? {
            let i = Int(x / step)
            return x >= 0 && i < tops.count ? i : nil
        }

        /// The bar as it is drawn above the line.
        package func frame(_ index: Int) -> CGRect {
            CGRect(x: x(index), y: tops[index], width: bar, height: max(2, zero - tops[index]))
        }
    }

    private func chart(_ size: CGSize) -> some View {
        let bars = bars, layout = Layout(bars, size), selected = picking ? nil : report.selected
        let end = report.question.until ?? report.overview?.untilMs ?? 0
        let shown = selected.map { [$0] } ?? report.listed.filter { $0.tone != .note }
        let marks = DayMarks.marks(shown, on: bars, until: end)
        let hot = Set(marks.flatMap { Array($0.bars) })
        let trouble = selected.map { $0.tone != .note } ?? true
        let picked = picked
        return ZStack(alignment: .topLeading) {
            Canvas { context, _ in
                context.fill(Path(CGRect(x: 0, y: layout.zero + 0.5, width: size.width, height: 0.5)), with: .color(Theme.line))
                for (i, bar) in bars.enumerated() {
                    let marked = hot.contains(i), chosen = opened == bar.startMs
                    let quiet = picked ? !chosen : selected != nil && !marked
                    let x = layout.x(i), radius = min(2.5, layout.bar / 2)
                    if hover == i || chosen {
                        context.fill(Path(roundedRect: CGRect(x: layout.step * CGFloat(i), y: layout.tops[i] - 3, width: layout.step,
                                                              height: size.height - layout.tops[i] + 3), cornerRadius: 3), with: .color(Theme.fill))
                    }
                    let height = Layout.height(bar.downloadedBytes, layout.scale)
                    let color = marked && trouble ? Theme.reject : Theme.downBar
                    context.fill(Path(roundedRect: CGRect(x: x, y: layout.zero - height, width: layout.bar, height: height), cornerRadius: min(radius, height / 2)),
                                 with: .color(color.opacity(quiet ? 0.34 : marked && trouble ? 1 : 0.86)))
                    let up = Layout.height(bar.uploadedBytes, layout.scale)
                    context.fill(Path(roundedRect: CGRect(x: x, y: layout.zero + 2, width: layout.bar, height: up), cornerRadius: min(radius, up / 2)),
                                 with: .color(Theme.upBar.opacity(quiet ? 0.3 : 0.8)))
                }
            }.accessibilityLabel(L("流量图"))
            names(marks, shown, layout, size, trouble: trouble).opacity(picked ? 0.45 : 1)
        }
    }

    #if os(macOS)
    private static let font = PlatformFont.systemFont(ofSize: 11.5, weight: .medium)
    #else
    /// Follows the reader's own size as far as the space above the bars allows.
    private static var font: PlatformFont {
        .systemFont(ofSize: min(15, UIFontMetrics(forTextStyle: .caption1).scaledValue(for: 12)), weight: .medium)
    }
    #endif

    private func names(_ marks: [DayMarks.Mark], _ problems: [InsightProblem], _ layout: Layout, _ size: CGSize, trouble: Bool) -> some View {
        let font = Self.font
        let titles = Dictionary(problems.map { ($0.id, MenuText.fitting(window.store.words($0).title, width: min(190, size.width * 0.42), font: font)) },
                                uniquingKeysWith: { a, _ in a })
        let widths = titles.mapValues { ceil(($0 as NSString).size(withAttributes: [.font: font]).width) + 2 }
        let placed = DayMarks.place(marks, widths: widths, tops: layout.tops, step: layout.step, width: size.width)
        return ForEach(problems.filter { placed[$0.id] != nil }, id: \.id) { problem in
            let frame = placed[problem.id] ?? .zero
            Button { open(problem) } label: {
                Text(titles[problem.id] ?? "").font(Font(font)).foregroundStyle(trouble ? Theme.reject : Theme.t2)
                    .fixedSize().frame(width: frame.width, height: frame.height).contentShape(Self.target)
            }.buttonStyle(.plain).offset(x: frame.minX, y: frame.minY)
        }
    }

    #if os(macOS)
    private static let target = Rectangle()
    #else
    /// A finger's worth around a name.
    private static var target: some InsettableShape { Rectangle().inset(by: -12) }
    #endif
}

/// The hours or days under a ``DayPlot``.
package struct DayAxis: View {
    let overview: InsightOverview?
    let live: Bool

    package init(report: DiscoveryReport) {
        overview = report.overview
        live = report.question.until == nil
    }

    package var body: some View {
        GeometryReader { area in
            if let first = overview?.bars.first, let last = overview?.bars.last {
                let width = area.size.width, range = first.startMs..<(last.startMs + last.durationMs)
                let days = DayTicks.countsDays(range)
                let every = days ? (width > 760 ? 1 : 2) : width > 1_100 ? 3 : 6
                ForEach(DayTicks.ticks(range, days: days, every: every)) { tick in
                    let x = width * CGFloat(Double(tick.at - range.lowerBound) / Double(range.upperBound - range.lowerBound))
                    if x > 22, x < width - (live ? 48 : 26) { Text(tick.label).fixedSize().position(x: x, y: 11) }
                }
                if live { Text(L("现在")).fixedSize().position(x: width - 13, y: 11) }
            }
        }
        .font(.system(size: 11)).monospacedDigit().foregroundStyle(OverviewCaption()).frame(height: 18).accessibilityHidden(true)
    }
}

/// How much moved one way, large.
package struct BigBytes: View {
    let up: Bool
    let bytes: UInt64?

    package init(up: Bool, bytes: UInt64?) {
        self.up = up
        self.bytes = bytes
    }

    package var body: some View {
        let (number, unit) = bytes.map { Format.splitBytes(Double($0)) } ?? ("—", "")
        let color = up ? Theme.upText : Theme.downText
        VStack(alignment: .leading, spacing: 0) {
            HStack(spacing: 5) {
                Image(systemName: up ? "arrow.up" : "arrow.down").font(.overview(11, .caption, weight: .semibold))
                Text(TextTable.text(.word, up ? "side.upload" : "side.download")).font(.overview(12.5, .subheadline, weight: .medium))
            }.foregroundStyle(color)
            HStack(alignment: .firstTextBaseline, spacing: 6) {
                Text(number).font(.overview(28, .title, weight: .medium)).monospacedDigit().foregroundStyle(Theme.t1)
                    .contentTransition(.numericText(value: Double(bytes ?? 0)))
                Text(unit).font(.overview(12, .subheadline)).foregroundStyle(OverviewCaption())
            }
        }.fixedSize().accessibilityElement(children: .combine)
    }
}
