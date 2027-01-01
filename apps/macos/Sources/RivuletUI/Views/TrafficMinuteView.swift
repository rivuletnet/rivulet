import RivuletControl
import SwiftUI

/// A snapshot of the bar that was clicked. Its timestamp, not its slot, identifies
/// the minute as the chart scrolls under the popover.
public struct TrafficMinuteView: View {
    typealias Dimension = TrafficBreakdown.Dimension
    typealias Row = TrafficBreakdown.Row

    public static let size = CGSize(width: 410, height: 366)
    let point: TrafficPoint
    let connection: any KernelConnection
    @State private var data: TrafficBreakdown?
    @State private var failure: String?
    @State private var dimension = Dimension.app
    @State private var byUpload: Bool
    @State private var selection: Row.Key?

    public init(point: TrafficPoint, connection: any KernelConnection) {
        self.point = point
        self.connection = connection
        _byUpload = State(initialValue: point.uploadedBytes > point.downloadedBytes)
    }

    public var body: some View {
        VStack(alignment: .leading, spacing: 12) {
            let snapshot = data?.point ?? point
            HStack {
                Text(String(Format.clock(point.timeMs).prefix(5)))
                    .font(.headline.monospacedDigit())
                if snapshot.partial == true, let data, !data.legacy {
                    Text(L("截至 %@", Format.clock(snapshot.timeMs + snapshot.intervalMs)))
                        .font(.caption).foregroundStyle(.secondary)
                }
                Spacer()
                total(snapshot.downloadedBytes, upload: false)
                total(snapshot.uploadedBytes, upload: true)
            }
            if let data {
                if snapshot.downloadedBytes == 0 && snapshot.uploadedBytes == 0 {
                    message(L("这一分钟没有流量"))
                } else {
                    content(data)
                }
            } else if let failure {
                message(failure)
            } else {
                ProgressView().controlSize(.small).frame(maxWidth: .infinity, maxHeight: .infinity)
            }
        }
        .padding(16)
        .frame(width: Self.size.width, height: Self.size.height)
        .task {
            do {
                data = try await TrafficBreakdown.read(point, from: connection)
                if data == nil { failure = L("这一分钟已不在流量历史中") }
                if data?.legacy == true { dimension = .outbound }
            } catch {
                failure = L("未能读取这一分钟的流量")
            }
        }
    }

    private func message(_ text: String) -> some View {
        Text(text).foregroundStyle(.secondary).frame(maxWidth: .infinity, maxHeight: .infinity)
    }

    private func total(_ amount: UInt64, upload: Bool) -> some View {
        Label(Format.bytes(Double(amount)), systemImage: upload ? "arrow.up" : "arrow.down")
            .monospacedDigit().foregroundStyle(upload ? Theme.up : Theme.down)
            .accessibilityLabel(TextTable.text(.word, upload ? "side.upload" : "side.download") + " " + Format.bytes(Double(amount)))
    }

    @ViewBuilder private func content(_ data: TrafficBreakdown) -> some View {
        let rows = data.rows(dimension, byUpload: byUpload)
        let selected = rows.first { $0.id == selection }
        if let selected {
            HStack {
                Button { selection = nil } label: { Image(systemName: "chevron.left") }
                    .buttonStyle(.plain).accessibilityLabel(L("返回排行"))
                Text(title(selected.id)).fontWeight(.medium).lineLimit(1).truncationMode(.middle)
                Spacer()
                Text(RivuletLanguage.current.count(.connections, selected.flows.count)).foregroundStyle(.secondary)
            }
        } else if data.legacy {
            Text(L("当前版本只提供出口用量")).font(.callout).foregroundStyle(.secondary)
        } else {
            Picker(L("按来源查看"), selection: $dimension) {
                ForEach(Dimension.allCases, id: \.self) { Text($0.title).tag($0) }
            }
            .pickerStyle(.segmented).labelsHidden()
        }
        HStack(spacing: 8) {
            Text(selected == nil ? dimension.title : L("相关连接")).foregroundStyle(.secondary)
            Spacer()
            sortButton(upload: false)
            sortButton(upload: true)
            Color.clear.frame(width: 10, height: 1)
        }
        .font(.callout)
        ScrollView {
            LazyVStack(spacing: 0) {
                if let selected {
                    let key: KeyPath<TrafficContribution, UInt64> = byUpload ? \.uploadedBytes : \.downloadedBytes
                    ForEach(selected.flows.sorted { $0[keyPath: key] > $1[keyPath: key] }, id: \.self) { item in
                        FlowLine(item: item, data: data, connection: connection, dimension: dimension)
                    }
                } else {
                    ForEach(rows) { row in
                        let label = HStack(spacing: 8) {
                            Text(title(row.id)).lineLimit(1).truncationMode(.middle)
                                .foregroundStyle(row.id == .other ? .secondary : .primary)
                            Spacer(minLength: 0)
                            Amounts(down: row.bytes.downloadedBytes, up: row.bytes.uploadedBytes, more: !row.flows.isEmpty)
                        }
                        .frame(height: 34)
                        .contentShape(Rectangle())
                        if row.flows.isEmpty {
                            label.help(title(row.id))
                        } else {
                            Button { selection = row.id } label: { label }
                                .buttonStyle(.plain).help(title(row.id))
                        }
                        Divider()
                    }
                }
            }
        }
        .id(selection ?? .name(dimension.rawValue))
    }

    private func title(_ id: Row.Key) -> String {
        switch id {
        case .name(let name): dimension == .service ? data?.site(name) ?? name : name
        case .unknown: L("未识别%@", dimension.title)
        case .other: dimension == .outbound ? L("未归入出口") : L("无连接明细")
        }
    }

    private func sortButton(upload: Bool) -> some View {
        let label = upload ? TextTable.text(.word, "side.upload") : TextTable.text(.word, "side.download")
        return Button { byUpload = upload } label: {
            HStack(spacing: 3) {
                Text(label)
                if byUpload == upload { Image(systemName: "chevron.down").font(.caption2.bold()) }
            }
            .frame(width: 76, alignment: .trailing)
            .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        .foregroundStyle(byUpload == upload ? .primary : .secondary)
        .help(L("按%@量从多到少排列", label))
    }

    private struct Amounts: View {
        let down, up: UInt64
        let more: Bool
        var body: some View {
            Text(Format.bytes(Double(down))).frame(width: 76, alignment: .trailing).monospacedDigit()
            Text(Format.bytes(Double(up))).frame(width: 76, alignment: .trailing).monospacedDigit()
            Image(systemName: "chevron.right").font(.caption).foregroundStyle(.tertiary)
                .frame(width: 10).opacity(more ? 1 : 0)
        }
    }

    private struct FlowLine: View {
        let item: TrafficContribution
        let data: TrafficBreakdown
        let connection: any KernelConnection
        let dimension: Dimension
        @State private var expanded = false
        @State private var details: String?

        var body: some View {
            Button { expanded.toggle() } label: {
                HStack(spacing: 8) {
                    VStack(alignment: .leading, spacing: 2) {
                        Text(dimension == .app ? item.service.map(data.site) ?? L("未识别服务") : item.app ?? L("未识别应用"))
                            .lineLimit(1).truncationMode(.middle)
                        Text(L("%@ 开始 · #%@", Format.clock(item.startedMs), String(item.id)))
                            .font(.caption).foregroundStyle(.secondary)
                    }
                    Spacer(minLength: 0)
                    Amounts(down: item.downloadedBytes, up: item.uploadedBytes, more: true)
                }
                .frame(height: 46)
                .contentShape(Rectangle())
            }
            .buttonStyle(.plain)
            if expanded {
                Text(details ?? L("正在读取连接…"))
                    .font(.callout).foregroundStyle(.secondary).textSelection(.enabled)
                    .frame(maxWidth: .infinity, alignment: .leading).padding(.bottom, 8)
                    .task {
                        do {
                            guard let flow = try await data.flow(item, from: connection) else {
                                details = L("连接记录已不可用")
                                return
                            }
                            let row = FlowRow(flow: flow)
                            details = [row.domain, row.destination, row.outbound, row.rule].compactMap { $0 }.joined(separator: " · ")
                        } catch {
                            details = L("未能读取连接")
                        }
                    }
            }
            Divider()
        }
    }
}
