import RivuletControl
import SwiftUI

/// The traffic over time on top. Below it what moved the most, or the chosen problem.
struct DiscoveryPage: View {
    let window: WindowModel
    let report: DiscoveryReport

    var body: some View {
        GeometryReader { area in
            VStack(spacing: 12) {
                DayChart(window: window, report: report, plot: (area.size.height * 0.24).rounded().clamped(96, 230))
                    .padding(.horizontal, 24)
                if let problem = report.selected {
                    ProblemPanel(window: window, problem: problem, detail: report.detail?.problem.id == problem.id ? report.detail : nil,
                                 width: area.size.width - 32)
                        .id(problem.id).padding(.horizontal, 16)
                } else {
                    Movers(window: window, report: report, width: (area.size.width - 44) / 2).padding(.horizontal, 16)
                }
            }.padding(.top, 6).padding(.bottom, 16)
        }
        .onExitCommand { report.select(nil) }
        .task(id: report.question) { await report.refresh(showing: true) }
    }
}

struct GlassPanel<Content: View>: View {
    @ViewBuilder let content: () -> Content
    var body: some View {
        let shape = RoundedRectangle(cornerRadius: 18, style: .continuous)
        content().frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .topLeading)
            .clipShape(shape).workspaceGlass(shape)
    }
}

private struct Movers: View {
    let window: WindowModel
    let report: DiscoveryReport
    let width: CGFloat

    var body: some View {
        let apps = report.movers(.source) { AppIdentities.shared.identity($0)?.name }, sites = report.movers(.site) { _ in nil }
        let most = max(1, report.mostMoved)
        HStack(spacing: 12) {
            card(L("流量最多的应用"), apps, most)
            card(L("流量最多的网站"), sites, most)
        }
    }

    private func card(_ title: String, _ rows: [DiscoveryReport.Mover], _ most: UInt64) -> some View {
        let query = report.search.trimmingCharacters(in: .whitespaces)
        let meter: CGFloat = width > 430 ? min(170, width * 0.26) : width > 320 ? 38 : 0
        return GlassPanel {
            VStack(alignment: .leading, spacing: 0) {
                Text(title).font(.system(size: 13, weight: .semibold)).padding(.horizontal, 18).padding(.top, 14).padding(.bottom, 7)
                    .accessibilityAddTraits(.isHeader)
                if rows.isEmpty {
                    if report.overview != nil {
                        Text(query.isEmpty ? L("没有记录") : L("没有匹配的结果")).font(.callout).foregroundStyle(Theme.t3).frame(maxWidth: .infinity, maxHeight: .infinity)
                    }
                } else {
                    ScrollView {
                        LazyVStack(spacing: 0) {
                            ForEach(rows) { row($0, most: most, meter: meter) }
                        }.padding(.horizontal, 8).padding(.bottom, 8)
                    }
                }
            }
        }
    }

    private func row(_ item: DiscoveryReport.Mover, most: UInt64, meter: CGFloat) -> some View {
        let (number, unit) = Format.splitBytes(Double(item.total))
        return Button { window.choose([item.point]) } label: {
            HStack(spacing: 11) {
                LinkIdentity(point: item.point, size: 26)
                Text(item.point.title).font(.system(size: 13)).truncationMode(.middle)
                Spacer(minLength: 0)
                if let note = item.note {
                    if meter > 0 { Text(item.said).font(.system(size: 11.5)).foregroundStyle(note == .failing ? Theme.danger : Theme.reject).fixedSize() }
                    else { ConditionMark(condition: note, axis: item.id.axis) }
                }
                HStack(alignment: .firstTextBaseline, spacing: 3) {
                    Text(number).font(.system(size: 13.5, weight: .medium)).monospacedDigit()
                    Text(unit).font(.system(size: 11)).foregroundStyle(OverviewCaption())
                }.fixedSize().frame(width: 66, alignment: .trailing)
                if meter > 0 {
                    HStack(spacing: 2) {
                        let part = { (bytes: UInt64) in meter * CGFloat(bytes) / CGFloat(most) }
                        RoundedRectangle(cornerRadius: 2).fill(Theme.downBar).frame(width: max(1.5, part(item.down)), height: 5)
                        RoundedRectangle(cornerRadius: 2).fill(Theme.upBar).frame(width: max(1.5, part(item.up)), height: 5)
                    }.frame(width: meter + 4, alignment: .leading)
                }
            }
            .lineLimit(1).padding(.horizontal, 10).frame(height: 40).contentShape(Rectangle())
        }
        .buttonStyle(OverviewButtonStyle(horizontalInset: 0))
        .help(item.point.title + "\n↓ " + Format.bytes(Double(item.down)) + "  ↑ " + Format.bytes(Double(item.up)))
    }
}
