import RivuletControl
import RivuletKit
import SwiftUI

package struct OverviewLine: View {
    package init() {}

    package var body: some View {
        Rectangle().fill(.primary.opacity(0.115)).frame(height: 0.5)
    }
}

/// Both axes of each popover use the same baseline, even as values change width.
package struct OverviewValue: View {
    let title: String
    let value: String

    package init(_ title: String, _ value: String) {
        self.title = title
        self.value = value
    }

    package var body: some View {
        HStack(alignment: .firstTextBaseline, spacing: 12) {
            Text(title).foregroundStyle(.secondary).fixedSize()
            Spacer(minLength: 0)
            Text(value).monospacedDigit().multilineTextAlignment(.trailing)
                .fixedSize(horizontal: false, vertical: true).textSelection(.enabled)
        }
        .accessibilityElement(children: .combine)
    }
}

package struct OverviewLatencyBar: View {
    let measure: HomeLayers.Measure?
    let limit: Double
    let color: Color

    package init(measure: HomeLayers.Measure?, limit: Double, color: Color) {
        self.measure = measure
        self.limit = limit
        self.color = color
    }

    package var body: some View {
        Canvas { context, size in
            guard let measure, limit > 0 else { return }
            let rail = CGRect(x: 0, y: 4.5, width: size.width, height: 3)
            context.fill(Path(roundedRect: rail, cornerRadius: 1.5), with: .color(.primary.opacity(0.115)))
            let width = max(2.5, min(size.width, size.width * measure.median / limit))
            let used = CGRect(x: 0, y: rail.minY, width: width, height: rail.height)
            context.fill(Path(roundedRect: used, cornerRadius: 1.5), with: .color(color))
            if let ref = measure.reference {
                let x = min(size.width - 0.5, max(0.5, (size.width * ref / limit).rounded()))
                context.fill(Path(CGRect(x: x - 0.5, y: 1, width: 1, height: 10)), with: .color(.primary.opacity(0.68)))
            }
        }
        .accessibilityHidden(true)
    }
}

/// The details of a figure: a popover on the Mac, a sheet on the phone.
package struct OverviewPopover<Content: View>: View {
    let width: CGFloat
    let content: () -> Content

    package init(width: CGFloat = 304, @ViewBuilder content: @escaping () -> Content) {
        self.width = width
        self.content = content
    }

    package var body: some View {
        #if os(macOS)
        ViewThatFits(in: .vertical) {
            details.padding(18).fixedSize(horizontal: false, vertical: true)
            ScrollView { details.padding(18) }.frame(height: 400)
        }
        .frame(width: width).frame(maxHeight: 400, alignment: .top)
        #else
        details.modifier(OverviewPanel(width: width))
        #endif
    }

    private var details: some View {
        VStack(alignment: .leading, spacing: HomeMetrics.compact ? 13 : 9, content: content)
            .frame(maxWidth: .infinity, alignment: .leading)
            .fixedSize(horizontal: false, vertical: true)
    }
}

/// A popover's fixed width and margin; on the phone, a sheet as tall as what it holds.
package struct OverviewPanel: ViewModifier {
    let width: CGFloat
    #if os(iOS)
    @State private var height: CGFloat = 320
    #endif

    package init(width: CGFloat) {
        self.width = width
    }

    package func body(content: Content) -> some View {
        #if os(macOS)
        content.frame(width: width).padding(18)
        #else
        ScrollView {
            content.padding(.horizontal, 24).padding(.top, 30).padding(.bottom, 12)
                .onGeometryChange(for: CGFloat.self) { ceil($0.size.height) } action: { height = $0 }
        }
        .scrollBounceBehavior(.basedOnSize)
        .presentationDetents([.height(height), .large])
        .presentationDragIndicator(.visible)
        #endif
    }
}

extension View {
    /// The Mac's link among the text; a plain tinted button on the phone, which has no such style.
    @ViewBuilder package func linkButton() -> some View {
        #if os(macOS)
        buttonStyle(.link)
        #else
        buttonStyle(.borderless)
        #endif
    }

    /// A text action at the end of a popover; the phone's bordered button is a finger wide.
    @ViewBuilder package func overviewLink() -> some View {
        #if os(macOS)
        buttonStyle(.link)
        #else
        buttonStyle(.glass).controlSize(.large).frame(maxWidth: .infinity).padding(.top, 4)
        #endif
    }
}

package struct OverviewNotes: View {
    let lines: [HomeConclusions.Line]

    package init(lines: [HomeConclusions.Line]) {
        self.lines = lines
    }

    package var body: some View {
        ForEach(lines) { line in
            Text(line.line).foregroundStyle(line.tone == .problem ? Theme.reject.mix(with: Theme.t1, by: 0.34) : .secondary)
                .fixedSize(horizontal: false, vertical: true)
        }
    }
}

/// The numbers in the columns describe different stages. Only compare like with
/// like here, and keep the other stages available without making a second chart.
package struct ReadingDetails: View {
    let model: WindowModel
    let entry: OverviewReadings.Entry
    @Environment(\.dismiss) private var dismiss

    package init(model: WindowModel, entry: OverviewReadings.Entry) {
        self.model = model
        self.entry = entry
    }

    package var body: some View {
        OverviewPopover(width: 324) {
            VStack(alignment: .leading, spacing: 3) {
                Text(entry.title).font(.headline).textSelection(.enabled)
                let domain = entry.service.flatMap { $0.siteName == nil ? nil : $0.siteDomain }
                let detail = [domain, entry.subtitle.isEmpty ? nil : entry.subtitle].compactMap { $0 }.joined(separator: " · ")
                if !detail.isEmpty { Text(detail).foregroundStyle(.secondary).textSelection(.enabled) }
            }
            OverviewLine()
            OverviewValue(entry.metric, entry.reading)
            if let ref = entry.measure?.reference {
                OverviewValue(L("平时"), Format.ms(ref))
            }
            if !provenance.isEmpty {
                Text(provenance).font(.callout).foregroundStyle(.secondary)
            }
            if let service = entry.service {
                ForEach(service.segments.filter { $0.stage != .firstDownload }, id: \.stage) { segment in
                    OverviewValue(HomeLayers.stageName(segment.stage), Format.ms(segment.measure.median))
                }
                OverviewValue(L("近 15 分钟已结束连接"), String(service.flows))
            } else if !entry.routes.isEmpty, entry.probe == nil {
                // Of every group the row names.
                let grouped = entry.routes.contains { $0.group != nil }
                let tcp = entry.routes.reduce(0) { $0 + $1.tcpFlows }, udp = entry.routes.reduce(0) { $0 + $1.udpFlows }
                OverviewLine()
                OverviewValue(grouped ? L("近 15 分钟分组流量占比") : L("近 15 分钟流量占比"), OverviewReadings.percent(entry.routes.reduce(0) { $0 + $1.share }))
                OverviewValue(grouped ? L("分组连接") : L("连接记录"), "TCP \(tcp)   UDP \(udp)")
            }
            if let change = entry.switched { Text(change).foregroundStyle(.secondary) }
            OverviewNotes(lines: entry.extraNotes)
            OverviewLine()
            Button(L("在洞察中查看")) {
                dismiss()
                let layer: HomeLayer = entry.service == nil ? .nodes : .services
                layer.open(model, name: entry.key)
            }
            .overviewLink()
        }
    }

    private var provenance: String {
        let source: String? = switch entry.source {
        case .session: L("复用会话")
        case .connect: L("新建连接")
        default: nil
        }
        let samples = entry.measure?.samples.map { L("%@ 个样本", $0) }
        return [source, samples].compactMap { $0 }.joined(separator: " · ")
    }
}

package struct FamilyMarks: View {
    let network: HomeLayers.Network

    package init(network: HomeLayers.Network) {
        self.network = network
    }

    package var body: some View {
        HStack(spacing: 11) {
            if network.ipv4 != .unused { FamilyMark(label: "IPv4", family: network.ipv4) }
            if network.ipv6 == .handled {
                Text(L("IPv6 已绕过")).font(.caption).foregroundStyle(.secondary).fixedSize()
            } else if network.ipv6 != .unused {
                FamilyMark(label: "IPv6", family: network.ipv6)
            }
        }
    }
}

package struct OverviewNetworkDetails: View {
    let model: WindowModel
    let network: HomeLayers.Network
    let notes: [HomeConclusions.Line]
    @Environment(\.dismiss) private var dismiss

    package init(model: WindowModel, network: HomeLayers.Network, notes: [HomeConclusions.Line]) {
        self.model = model
        self.network = network
        self.notes = notes
    }

    package var body: some View {
        OverviewPopover(width: 365) {
            HStack {
                Text(L("当前网络")).font(.headline)
                Spacer()
                if let identity = network.identity {
                    NetworkNameMenu(store: model.store, network: identity) {
                        Text(L("管理名称")).foregroundStyle(.tint)
                    }
                }
            }
            Text(network.name ?? L("未知网络")).font(.overview(14, .body)).textSelection(.enabled)
            if let id = network.identity, NetworkNames.userName(id) != nil, NetworkNames.fallback(id) != network.name {
                Text(NetworkNames.fallback(id)).foregroundStyle(.secondary).textSelection(.enabled)
            }
            OverviewLine()
            if network.ipv4 != .unused || network.ipv6 != .unused {
                HStack {
                    Text(L("网络协议")).foregroundStyle(.secondary)
                    Spacer()
                    FamilyMarks(network: network)
                }
            }
            OverviewValue(L("直连延迟"), network.direct.map { Format.ms($0.median) } ?? "—")
            if let ref = network.direct?.reference { OverviewValue(L("平时"), Format.ms(ref)) }
            Text(L("近 15 分钟")).font(.subheadline).foregroundStyle(.secondary)
            if let share = network.share { OverviewValue(L("直连流量占比"), OverviewReadings.percent(share)) }
            OverviewValue(L("直连记录"), "TCP \(network.tcpFlows)   UDP \(network.udpFlows)")
            OverviewNotes(lines: notes)
            OverviewLine()
            Button(L("在洞察中查看")) {
                dismiss()
                HomeLayer.network.open(model)
            }.overviewLink()
        }
    }
}

package struct DailyTraffic: View {
    let model: WindowModel
    let dismiss: () -> Void

    package init(model: WindowModel, dismiss: @escaping () -> Void) {
        self.model = model
        self.dismiss = dismiss
    }

    package var body: some View {
        let data = model.today()
        let split = model.todayDestinations()
        VStack(alignment: .leading, spacing: 10) {
            Text(L("今日流量")).font(.headline)
            OverviewValue(TextTable.text(.word, "side.download"), Format.bytes(Double(data.down)))
            OverviewValue(TextTable.text(.word, "side.upload"), Format.bytes(Double(data.up)))
            if split.total > 0 {
                OverviewLine()
                if split.total > split.unknown {
                    share(L("代理"), split.proxy, split.total)
                    share(TextTable.text(.word, "mode.direct"), split.direct, split.total)
                    if split.mesh > 0 { share(L("组网"), split.mesh, split.total) }
                }
                if split.unknown > 0 { share(L("未分类"), split.unknown, split.total) }
            }
            OverviewLine()
            Button(L("查看全天流量")) {
                model.range = .day
                dismiss()
            }.overviewLink()
        }
        .modifier(OverviewPanel(width: 218))
    }

    private func share(_ name: String, _ bytes: UInt64, _ total: UInt64) -> some View {
        OverviewValue(name, Format.bytes(Double(bytes)) + "   " + HomeData.percent(bytes, of: total))
    }
}

/// The kernel's own memory and how long it has run.
package struct RuntimeDetails: View {
    let model: WindowModel

    package init(model: WindowModel) {
        self.model = model
    }

    package var body: some View {
        let resident = model.stats?.residentBytes ?? 0
        VStack(alignment: .leading, spacing: 11) {
            Text(TextTable.text(.word, "state_store.runtime_state")).font(.headline)
            if let since = model.store.activeSinceMs {
                OverviewValue(L("已运行"), HomeData.uptime(since: since, now: Date()))
            }
            OverviewValue(L("常驻内存"), resident > 0 ? Format.bytes(Double(resident)) : "—")
            if let bytes = model.appFootprint { OverviewValue(L("客户端内存占用"), Format.bytes(Double(bytes))) }
            if let stats = model.stats { OverviewValue(L("活动连接"), String(stats.usersFlows)) }
        }
        .modifier(OverviewPanel(width: 220))
    }
}

