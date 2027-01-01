import RivuletControl
import SwiftUI

/// The top of 发现: how much moved and when, and which stretches had a problem.
struct DayChart: View {
    let window: WindowModel
    let report: DiscoveryReport
    let plot: CGFloat
    @State private var hover: Int?
    /// The bar whose details are open, by its start.
    @State private var opened: UInt64?

    private var bars: [InsightBar] { report.overview?.bars ?? [] }

    var body: some View {
        let selected = report.selected
        VStack(alignment: .leading, spacing: 0) {
            HStack(alignment: .top, spacing: 0) {
                HStack(alignment: .top, spacing: 34) {
                    BigBytes(up: false, bytes: selected?.downloadedBytes ?? report.overview?.downloadedBytes)
                    BigBytes(up: true, bytes: selected?.uploadedBytes ?? report.overview?.uploadedBytes)
                }
                Spacer(minLength: 12)
                WorkspaceSegments(title: L("时段"), options: DiscoveryReport.Span.allCases,
                                  selection: Binding(get: { report.span }, set: { report.choose($0) })) { span, active in
                    Text(span.title).fontWeight(active ? .semibold : .medium).frame(width: 64, height: 26)
                }
            }.frame(height: 54, alignment: .top)
            GeometryReader { area in chart(area.size) }.frame(height: plot)
            DayAxis(report: report)
        }
    }

    private func chart(_ size: CGSize) -> some View {
        let bars = bars, layout = DayPlot.Layout(bars, size)
        return DayPlot(window: window, report: report, hover: hover, opened: opened) { problem in
            report.select(report.selection == problem.id ? nil : problem.id)
        }
        .contentShape(Rectangle())
        .onContinuousHover { phase in
            if case .active(let at) = phase { hover = layout.index(at.x) } else { hover = nil }
        }
        .onTapGesture { at in
            guard let i = layout.index(at.x) else { return }
            opened = opened == bars[i].startMs ? nil : bars[i].startMs
        }
        .popover(isPresented: Binding(get: { opened != nil && bars.contains { $0.startMs == opened } }, set: { if !$0 { opened = nil } }),
                 attachmentAnchor: .rect(.rect(bars.firstIndex { $0.startMs == opened }.map(layout.frame) ?? .zero))) {
            if let bar = bars.first(where: { $0.startMs == opened }) {
                BarDetail(window: window, bar: bar, problems: report.problems(during: bar)) { opened = nil }
            }
        }
    }
}

/// One bar: which outbounds carried it, and the problems that fell into it.
private struct BarDetail: View {
    let window: WindowModel
    let bar: InsightBar
    let problems: [InsightProblem]
    let close: () -> Void
    private static let most = 7

    var body: some View {
        let ways = bar.outbounds ?? []
        let now = Date(), start = Date(timeIntervalSince1970: Double(bar.startMs) / 1000)
        VStack(alignment: .leading, spacing: 4) {
            HStack {
                Text(ProblemWords.day(start, now: now) + " " + TimelineRows.clock(bar.startMs, seconds: false) + " – " + TimelineRows.clock(bar.startMs + bar.durationMs, seconds: false))
                    .font(.system(size: 12.5, weight: .semibold))
                Spacer(minLength: 20)
            }.padding(.horizontal, 8).padding(.bottom, 4)
            Grid(alignment: .leading, horizontalSpacing: 14, verticalSpacing: 0) {
                ForEach(ways.prefix(Self.most), id: \.outbound) { way in
                    let name = window.store.outboundName(way.outbound)
                    GridRow {
                        Button {
                            close()
                            window.choose([LinkPoint(.exit(way.outbound), name)])
                        } label: {
                            Text(name).truncationMode(.middle).frame(maxWidth: 170, alignment: .leading).frame(height: 26).contentShape(Rectangle())
                        }.buttonStyle(OverviewButtonStyle(horizontalInset: -6)).help(name)
                        amounts(way.downloadedBytes, way.uploadedBytes)
                    }
                }
                if ways.count > Self.most {
                    let rest = ways.dropFirst(Self.most)
                    GridRow {
                        Text(L("其余 %@ 个", rest.count)).foregroundStyle(Theme.t3).frame(height: 26)
                        amounts(rest.reduce(0) { $0 &+ $1.downloadedBytes }, rest.reduce(0) { $0 &+ $1.uploadedBytes })
                    }
                }
                if ways.isEmpty { GridRow { Text(L("没有流量")).foregroundStyle(Theme.t3).frame(height: 26) } }
            }.padding(.horizontal, 8)
            if !problems.isEmpty {
                Divider().padding(.vertical, 3)
                ForEach(problems.prefix(4), id: \.id) { problem in
                    let words = window.store.words(problem)
                    Button {
                        close()
                        window.discovery.select(problem.id)
                    } label: {
                        HStack(spacing: 7) {
                            ProblemMark(words: words, size: 11)
                            Text(words.title).truncationMode(.middle)
                            Spacer(minLength: 0)
                            Text(words.when(now)).foregroundStyle(Theme.t3).fixedSize()
                        }.padding(.horizontal, 8).frame(height: 26).contentShape(Rectangle())
                    }.buttonStyle(OverviewButtonStyle(horizontalInset: 0))
                }
            }
        }
        .font(.system(size: 12)).monospacedDigit().lineLimit(1).padding(10).frame(minWidth: 250, maxWidth: 360)
    }

    @ViewBuilder private func amounts(_ down: UInt64, _ up: UInt64) -> some View {
        Text("↓ " + Format.bytes(Double(down))).foregroundStyle(Theme.downText).fixedSize().gridColumnAlignment(.trailing)
        Text("↑ " + Format.bytes(Double(up))).foregroundStyle(Theme.upText).fixedSize().gridColumnAlignment(.trailing)
    }
}
