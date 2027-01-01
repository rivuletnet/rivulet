import SwiftUI

/// Keep the network visible even when a warning makes the rest of the page scroll.
struct MacOverview: View {
    let model: WindowModel
    @State private var overflows = false
    /// What the panels listed when the pointer came over them, so that nothing moves under it.
    @State private var held: [OverviewReadings.Path] = []

    var body: some View {
        GeometryReader { proxy in
            let layout = OverviewLayout(size: proxy.size)
            let readings = OverviewReadings(model.homeInput(), count: layout.rowLimit, held: held)
            VStack(spacing: 0) {
                ScrollView {
                    VStack(spacing: 0) {
                        VStack(spacing: 0) {
                            MacOverviewTraffic(model: model, chartHeight: layout.chart, columnSpacing: layout.columns)
                                .padding(.top, layout.top)
                                .arrives(0, in: model)
                            OverviewTotals(model: model, spacing: layout.columns)
                                .frame(height: layout.summary)
                                .arrives(1, in: model)
                        }
                        .padding(.horizontal, layout.inset)
                        OverviewColumns(model: model, layout: layout, readings: readings)
                            .onHover { held = $0 ? (readings.nodes + readings.services).map(\.id) : [] }
                            .padding(.horizontal, layout.panelInset)
                            .padding(.top, layout.padding)
                            .arrives(2, in: model)
                    }
                    .frame(maxWidth: OverviewLayout.maxWidth)
                    .frame(maxWidth: .infinity)
                }
                .scrollBounceBehavior(.basedOnSize)
                // Clip scrollable content at the footer, but not the resting glass shadows.
                .scrollClipDisabled(!overflows)
                .onScrollGeometryChange(for: Bool.self) { geometry in
                    geometry.contentSize.height > geometry.containerSize.height + 0.5
                } action: { _, value in overflows = value }
                OverviewFooter(model: model, network: readings.network, notes: readings.networkNotes, narrow: layout.narrow)
                    .padding(.horizontal, layout.contentInset)
                    .frame(height: layout.footer)
                    .workspaceGlass(.rect(cornerRadius: 16))
                    .arrives(3, in: model)
                    .padding(.horizontal, layout.panelInset)
                    .padding(.top, layout.gap).padding(.bottom, layout.padding)
                    .frame(maxWidth: OverviewLayout.maxWidth)
            }
        }
    }
}

struct OverviewLayout {
    static let maxWidth: CGFloat = 1120
    let inset: CGFloat
    let columns: CGFloat
    let top: CGFloat
    let chart: CGFloat
    let gap: CGFloat
    let row: CGFloat
    let heading: CGFloat
    let footer: CGFloat
    let summary: CGFloat
    let rowLimit: Int
    let narrow: Bool
    let padding: CGFloat
    let panelHeight: CGFloat
    var panelInset: CGFloat { min(20, round(inset * 0.67)) }
    var contentInset: CGFloat { narrow ? 12 : 16 }

    @MainActor init(size: CGSize) {
        let h = size.height
        let t = min(1, max(0, (h - 487) / 140))
        let small = min(1, max(0, (487 - h) / 45))
        let expansion = min(1, max(0, (h - 500) / 126))
        inset = min(38, max(20, round(min(size.width, Self.maxWidth) / 27)))
        columns = round(inset * 1.7)
        top = round(16 + t * 10 - small * 5)
        gap = round(9 + 4 * expansion)
        padding = round(10 + 6 * expansion)
        footer = round(42 + 10 * expansion)
        summary = round(41 + t * 10 - small * 4)
        heading = round(33 + 10 * expansion)
        rowLimit = 4 + min(4, Int(max(0, h - 629) / 55))
        narrow = size.width < 744

        // Fit whole rows. Give spare height to the chart before stretching individual rows.
        let count = CGFloat(rowLimit)
        let tail = round(5 + 5 * expansion)
        let fixed = top + MacOverviewTraffic.readoutHeight + summary + padding * 2 + gap + footer + heading + tail
        let available = h - fixed
        chart = min(180, max(44, round(available - count * (43 + 7.5 * t))))
        row = min(58, max(38, (available - chart) / count))
        panelHeight = heading + count * row + tail
    }
}

/// Keep rate ticks and changing traffic totals local to the readout. In particular,
/// do not rerank the node and service columns every time another second arrives.
private struct OverviewTotals: View {
    let model: WindowModel
    let spacing: CGFloat
    @State private var showTotals = false

    var body: some View {
        let today = model.today()
        let directions = "↓ \(Format.bytes(Double(today.down)))   ↑ \(Format.bytes(Double(today.up)))"
        let caption = model.stats.map { HomeData.activeCaption($0.outbounds, roles: model.store.summary.roles) } ?? ""
        HStack(spacing: spacing) {
            Button { showTotals.toggle() } label: {
                OverviewMetric(symbol: "chart.pie", title: L("今日流量"),
                               value: model.historyRead ? Format.bytes(Double(today.down + today.up)) : "—",
                               detail: model.historyRead ? directions : "")
            }
            .buttonStyle(OverviewButtonStyle(presented: showTotals))
            .help(L("查看今日流量分类"))
            .popover(isPresented: $showTotals) {
                DailyTraffic(model: model) { showTotals = false }
            }
            Button { model.openActiveConnections() } label: {
                OverviewMetric(symbol: "link", title: L("活动连接"),
                               value: model.stats.map { String($0.usersFlows) } ?? "—", detail: caption)
            }
            .buttonStyle(OverviewButtonStyle())
            .help(caption + L("\n一条连接可能没有出口，也可能计入多个出口。"))
            .accessibilityHint(L("查看活动连接。各出口单独计数。"))
        }
    }
}

private struct OverviewMetric: View {
    let symbol: String
    let title: String
    let value: String
    let detail: String
    @State private var hovering = false

    var body: some View {
        let parts = value.split(separator: " ", maxSplits: 1)
        HStack(alignment: .firstTextBaseline, spacing: 0) {
            Image(systemName: symbol)
                .font(.system(size: 12.5, weight: .medium)).foregroundStyle(OverviewCaption())
                .frame(width: 16).padding(.trailing, 6)
            Text(title).font(.system(size: 12.5)).foregroundStyle(.primary.opacity(0.73)).layoutPriority(1)
            Text(parts.first.map(String.init) ?? "—")
                .font(.system(size: 14, weight: .medium)).padding(.leading, 10)
            if parts.count == 2 {
                Text(parts[1]).font(.system(size: 12)).foregroundStyle(OverviewCaption()).padding(.leading, 4)
            }
            Image(systemName: "chevron.right").font(.system(size: 9))
                .foregroundStyle(hovering ? Color.accentColor : .secondary).padding(.leading, 6)
            Spacer(minLength: 8)
            ViewThatFits(in: .horizontal) {
                Text(detail).font(.system(size: 11.5)).foregroundStyle(OverviewCaption()).fixedSize()
                Color.clear.frame(width: 0, height: 0)
            }
        }
        .monospacedDigit().lineLimit(1)
        .frame(maxWidth: .infinity, minHeight: 30)
        .contentShape(Rectangle())
        .onHover { hovering = $0 }
        .accessibilityElement(children: .ignore)
        .accessibilityLabel(title + " " + value + L("，") + detail)
    }
}
