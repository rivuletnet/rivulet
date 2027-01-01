import RivuletControl
import RivuletKit
import SwiftUI

/// The device's last hour.
package struct DeviceActivityPanel: View {
    /// Re-read promptly when a live item changes or ends on a page without
    /// automatic reports.
    private struct Request: Equatable {
        let scope: WindowModel.ActivityScope?
        let held: [AttentionItem]
    }

    let model: WindowModel
    @State private var onDemand: WindowModel.ActivityReport?
    @State private var height: CGFloat = 0
    /// The temporary changes that hold, which can be taken back here.
    @State private var standing: Set<UInt64> = []
    @Environment(\.dismiss) private var dismiss

    package init(model: WindowModel) {
        self.model = model
    }

    package var body: some View {
        let scope = model.activityScope
        let report = model.liveActivity ?? (onDemand?.scope == scope ? onDemand : nil)
        VStack(spacing: 0) {
            Text(L("近 1 小时")).font(.overview(13.5, .headline, weight: .semibold))
                .frame(maxWidth: .infinity, alignment: .leading)
                .padding(.horizontal, 18)
                .padding(.top, HomeMetrics.compact ? 28 : 15).padding(.bottom, 6)
                .accessibilityAddTraits(.isHeader)

            ScrollView {
                VStack(alignment: .leading, spacing: 0) {
                    history(DeviceActivity(store: model.store, report: report), report: report)
                }
                .frame(maxWidth: .infinity, alignment: .leading)
                .padding(.horizontal, 18).padding(.vertical, 4)
                .onGeometryChange(for: CGFloat.self) { ceil($0.size.height) } action: { height = $0 }
            }
            .scrollBounceBehavior(.basedOnSize)
            #if os(macOS)
            .frame(height: height > 0 ? min(height, 394) : 394)
            #endif
        }
        .lineLimit(nil)
        #if os(macOS)
        .frame(width: 386)
        .padding(.bottom, 6)
        #else
        .presentationDetents([.medium, .large])
        .presentationDragIndicator(.visible)
        #endif
        .task(id: model.store.turns) { standing = await model.store.standingOverlays() }
        .task(id: Request(scope: scope, held: model.store.attention)) {
            guard let scope, !scope.automatic else { return }
            while let fresh = await model.readActivity(), !Task.isCancelled {
                onDemand = fresh
                do { try await Task.sleep(for: .seconds(15)) } catch { return }
            }
        }
    }

    @ViewBuilder private func history(_ activity: DeviceActivity, report: WindowModel.ActivityReport?) -> some View {
        if let entries = report?.timeline {
            let rows = activity.recent(
                entries, now: UInt64(Date().timeIntervalSince1970 * 1000), network: model.store.info?.network?.id,
                names: model.store.networks.mapValues(NetworkNames.label), history: model.activityHistory)
            if rows.isEmpty {
                empty(L("近 1 小时暂无事件"), symbol: "clock")
            } else {
                LazyVStack(alignment: .leading, spacing: 0) {
                    ForEach(rows) { row in
                        HStack(alignment: .firstTextBaseline, spacing: 12) {
                            Button { dismiss(); model.openActivity(row.entry) } label: {
                                ActivityEvent(row: row).frame(maxWidth: .infinity, alignment: .leading)
                                    .contentShape(Rectangle())
                            }
                            .buttonStyle(.plain)
                            if let id = row.overlay, standing.contains(id) {
                                Button(L("撤销")) {
                                    standing.remove(id)
                                    model.store.removeOverlay(id)
                                }
                                .buttonStyle(.borderless).font(.overview(12, .footnote))
                            }
                        }
                        if row.id != rows.last?.id { Divider() }
                    }
                }
            }
        } else if !model.store.status.isOpen, !model.store.reaching {
            empty(L("没有连上"), symbol: "bolt.slash")
        } else if report == nil {
            ProgressView().controlSize(.small).frame(maxWidth: .infinity).padding(.vertical, 38)
        } else {
            empty(L("暂时无法读取事件"), symbol: "clock")
        }
    }

    private func empty(_ message: String, symbol: String) -> some View {
        VStack(spacing: 10) {
            Image(systemName: symbol).font(.title2)
            Text(message)
        }
        .foregroundStyle(.secondary).frame(maxWidth: .infinity).padding(.vertical, 34)
    }
}

private struct ActivityEvent: View {
    let row: HomeLayers.Recent

    var body: some View {
        HStack(alignment: .firstTextBaseline, spacing: 12) {
            Text(ConclusionWords.clock(row.endMs ?? row.atMs))
                .font(.overview(12, .footnote)).monospacedDigit().foregroundStyle(.secondary).fixedSize()
            VStack(alignment: .leading, spacing: 5) {
                Text(row.text).font(.overview(13, .subheadline)).fixedSize(horizontal: false, vertical: true).textSelection(.enabled)
                if let detail = row.detail {
                    Text(detail).font(.caption).foregroundStyle(.secondary)
                }
                if let end = row.endMs, end >= row.atMs {
                    let minutes = (end - row.atMs) / 60_000
                    Text(minutes == 0 ? L("持续不到 1 分钟") : L("持续 %@ 分钟", minutes))
                        .font(.caption).foregroundStyle(.secondary)
                }
            }
            if row.endMs != nil {
                Spacer(minLength: 0)
                Text(row.entry.ended == .recovered ? TextTable.text(.conclusionEnd, "recovered") : L("已结束"))
                    .font(.overview(12, .footnote)).foregroundStyle(.secondary).fixedSize()
            }
        }
        .padding(.vertical, 12)
    }
}
