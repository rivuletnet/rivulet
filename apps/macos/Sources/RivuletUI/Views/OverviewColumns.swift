import SwiftUI

struct OverviewColumns: View {
    let model: WindowModel
    let layout: OverviewLayout
    let readings: OverviewReadings

    var body: some View {
        VStack(alignment: .leading, spacing: 0) {
            if let unavailable = model.insightUnavailable {
                Label(unavailable, systemImage: "exclamationmark.triangle")
                    .foregroundStyle(Theme.reject).padding(.bottom, 8)
            }
            // Sample the same backdrop along both inner edges without joining the panels.
            GlassEffectContainer(spacing: 0) {
                HStack(alignment: .top, spacing: layout.gap) {
                    if readings.direct {
                        panel { direct }
                    } else {
                        column(
                            readings.global ? L("全局节点") : TextTable.text(.objectKind, "node"), metric: L("往返延迟"),
                            entries: readings.nodes, total: nil, service: false,
                            help: L("近 15 分钟的节点路径和测速结果，点按查看全部节点")
                        ) { model.openConfigTarget(.members(.all)) }
                    }
                    column(
                        L("常用服务"), metric: L("首字节时间"), entries: readings.services, total: readings.serviceCount, service: true,
                        help: L("近 15 分钟已结束的连接，点按查看统计")
                    ) {
                        model.showDiscoveries(network: model.store.info?.network?.id)
                    }
                }
            }
        }
    }

    private func panel<Content: View>(@ViewBuilder content: () -> Content) -> some View {
        content()
            .padding(.horizontal, layout.contentInset)
            .frame(maxWidth: .infinity, minHeight: layout.panelHeight, alignment: .topLeading)
            .workspaceGlass(.rect(cornerRadius: 18))
    }

    private func column(
        _ name: String, metric: String, entries: [OverviewReadings.Entry], total: Int?, service: Bool,
        help: String, open: @escaping () -> Void
    ) -> some View {
        panel {
            VStack(alignment: .leading, spacing: 0) {
                HStack(spacing: 6) {
                    Button(action: open) {
                        HStack(spacing: 6) {
                            heading(name, service: service)
                            if let total, total > 0 {
                                Text(String(total)).font(.system(size: 12)).monospacedDigit().foregroundStyle(OverviewCaption())
                            }
                            Image(systemName: "chevron.right").font(.system(size: 9, weight: .medium)).foregroundStyle(.tertiary)
                        }.contentShape(Rectangle())
                    }
                    .buttonStyle(OverviewButtonStyle(verticalInset: -3)).help(help).accessibilityHint(help)
                    Spacer(minLength: 2)
                    if !entries.isEmpty { Text(metric).font(.system(size: 11.5)).foregroundStyle(OverviewCaption()) }
                }
                .lineLimit(1).frame(height: layout.heading)
                if entries.isEmpty {
                    let read = service ? readings.servicesRead : readings.nodesRead
                    Text(read ? L("暂无记录") : "").foregroundStyle(OverviewCaption()).frame(height: layout.row)
                }
                ForEach(entries.prefix(layout.rowLimit)) { entry in
                    OverviewRow(model: model, entry: entry, layout: layout, limit: readings.limit)
                }
            }
        }
    }

    @ViewBuilder private func heading(_ name: String, service: Bool) -> some View {
        GlyphView(service ? .site : .node, drawn: 19).font(.system(size: 14.5, weight: .medium))
            .frame(width: 19, height: 18).foregroundStyle(OverviewCaption()).accessibilityHidden(true)
        Text(name).font(.system(size: layout.heading < 40 ? 13.5 : 14.5, weight: .semibold))
    }

    private var direct: some View {
        let n = readings.network
        return VStack(alignment: .leading, spacing: 0) {
            Label(TextTable.text(.word, "mode.direct"), systemImage: "arrow.up.right")
                .font(.system(size: layout.heading < 40 ? 13.5 : 14.5, weight: .semibold))
                .frame(height: layout.heading)
            OverviewValue(L("直连延迟"), n.direct.map { Format.ms($0.median) } ?? "—").frame(height: layout.row)
            if let value = n.direct?.reference {
                OverviewValue(L("平时"), Format.ms(value)).frame(height: layout.row)
            }
            if let share = n.share {
                OverviewValue(L("近 15 分钟直连流量占比"), OverviewReadings.percent(share)).frame(height: layout.row)
            }
            OverviewValue(L("近 15 分钟连接"), "TCP \(n.tcpFlows)   UDP \(n.udpFlows)").frame(height: layout.row)
        }
        .frame(maxWidth: .infinity, alignment: .topLeading)
    }
}

private struct OverviewRow: View {
    let model: WindowModel
    let entry: OverviewReadings.Entry
    let layout: OverviewLayout
    let limit: Double
    @Environment(\.colorScheme) private var scheme
    @State private var showDetail = false

    var body: some View {
        Button { showDetail.toggle() } label: {
            HStack(spacing: layout.narrow ? 7 : 10) {
                if let site = entry.service {
                    let domain = site.siteDomain.flatMap { SiteIcons.shared.icon(for: $0) == nil ? nil : $0 }
                    SiteIconView(domain: domain, name: entry.title, size: 20).accessibilityHidden(true)
                }
                VStack(alignment: .leading, spacing: 2) {
                    HStack(spacing: 5) {
                        Text(entry.title).font(.system(size: layout.row < 45 ? 12.5 : 13.5))
                        if entry.flagObject {
                            Image(systemName: "exclamationmark.triangle.fill")
                                .font(.system(size: 11)).foregroundStyle(Theme.reject).accessibilityHidden(true)
                        }
                    }
                    if !entry.subtitle.isEmpty {
                        Text(entry.subtitle).font(.system(size: layout.row < 45 ? 11 : 11.5)).foregroundStyle(OverviewCaption())
                            .truncationMode(entry.service == nil ? .tail : .middle)
                    }
                }
                .truncationMode(.middle).frame(maxWidth: .infinity, alignment: .leading)
                figure
                OverviewLatencyBar(measure: entry.bar, limit: limit, color: entry.highlightReading ? Theme.reject : Theme.legNode)
                    .frame(width: layout.narrow ? 38 : 56, height: 12)
            }
            .frame(height: layout.row)
            .lineLimit(1)
        }
        .buttonStyle(OverviewButtonStyle(presented: showDetail, verticalInset: 1.5))
        .help(entry.hint)
        .accessibilityLabel(entry.hint)
        .accessibilityHint(L("查看读数详情"))
        .popover(isPresented: $showDetail, arrowEdge: entry.service == nil ? .trailing : .leading) {
            ReadingDetails(model: model, entry: entry)
        }
    }

    private var figure: some View {
        let warning = Theme.reject.mix(with: Theme.t1, by: scheme == .dark ? 0.2 : 0.34)
        let parts = entry.reading.split(separator: " ", maxSplits: 1)
        return VStack(alignment: .trailing, spacing: 2) {
            HStack(alignment: .firstTextBaseline, spacing: 3) {
                if entry.probe != nil { Text(entry.metric).font(.system(size: 11)).foregroundStyle(OverviewCaption()) }
                Text(parts.first ?? "—").font(.system(size: 13.5, weight: .medium))
                    .foregroundStyle(entry.highlightReading ? warning : (entry.bar == nil ? .secondary : .primary))
                if parts.count == 2 {
                    Text(parts[1]).font(.system(size: 11)).foregroundStyle(entry.highlightReading ? warning : .secondary)
                }
            }
            if entry.highlightReading, let comparison = entry.comparison {
                Text(comparison).font(.system(size: 11)).foregroundStyle(OverviewCaption())
            }
        }
        .monospacedDigit().fixedSize()
    }
}
