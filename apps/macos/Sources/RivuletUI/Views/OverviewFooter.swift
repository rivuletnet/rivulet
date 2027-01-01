import SwiftUI

struct OverviewFooter: View {
    let model: WindowModel
    let network: HomeLayers.Network
    let notes: [HomeConclusions.Line]
    let narrow: Bool
    @State private var showingNetwork = false

    private var name: String { network.name ?? L("未知网络") }
    private var problem: Bool { notes.contains { $0.tone == .problem } }
    private var directLimit: Double {
        let highest = max(network.direct?.median ?? 0, network.direct?.reference ?? 0)
        return max(100, (highest / 50).rounded(.up) * 50)
    }

    var body: some View {
        HStack(spacing: narrow ? 13 : 19) {
            Button { showingNetwork.toggle() } label: {
                HStack(spacing: narrow ? 8 : 12) {
                    ViewThatFits(in: .horizontal) {
                        HStack(spacing: narrow ? 8 : 12) {
                            identity
                            FamilyMarks(network: network)
                        }.fixedSize()
                        identity
                    }
                    Spacer(minLength: 0)
                    direct.fixedSize()
                }
                .frame(maxWidth: .infinity, minHeight: 32).contentShape(Rectangle())
            }
            .buttonStyle(OverviewButtonStyle(presented: showingNetwork))
            .help(networkHint).accessibilityHint(L("显示完整名称与网络详情"))
            .modifier(NetworkContextMenu(store: model.store, network: network.identity))
            .popover(isPresented: $showingNetwork) {
                OverviewNetworkDetails(model: model, network: network, notes: notes)
            }
            Divider().frame(height: 16)
            RuntimeButton(model: model)
        }
        .font(.system(size: narrow ? 11 : 12)).monospacedDigit()
    }

    /// Drop the protocol marks before shortening a long network name.
    private var identity: some View {
        HStack(spacing: 7) {
            GlyphView(NetworkSymbol.of(network.kind)).font(.system(size: 14, weight: .medium))
                .frame(width: 19).foregroundStyle(problem ? AnyShapeStyle(Theme.reject) : AnyShapeStyle(OverviewCaption()))
            Text(name).font(.system(size: 13, weight: .medium)).lineLimit(1).truncationMode(.middle)
            Image(systemName: "chevron.right").font(.system(size: 9, weight: .medium)).foregroundStyle(.tertiary)
        }
    }

    private var direct: some View {
        HStack(spacing: narrow ? 8 : 12) {
            HStack(alignment: .firstTextBaseline, spacing: 3) {
                Text(TextTable.text(.word, "mode.direct"))
                    .font(.system(size: 12)).foregroundStyle(OverviewCaption()).padding(.trailing, 4)
                let reading = network.direct.map { Format.ms($0.median) } ?? "—"
                let parts = reading.split(separator: " ", maxSplits: 1)
                Text(parts.first ?? "—").font(.system(size: 13.5, weight: .medium))
                    .foregroundStyle(network.connectSlower ? Theme.reject : Theme.t1)
                if parts.count == 2 {
                    Text(parts[1]).font(.system(size: 11)).foregroundStyle(OverviewCaption())
                }
            }
            if let measure = network.direct {
                OverviewLatencyBar(measure: measure, limit: directLimit, color: network.connectSlower ? Theme.reject : Theme.legLocal)
                    .frame(width: narrow ? 64 : 88, height: 12)
                if !narrow, let reference = measure.reference {
                    Text(L("平时 ") + Format.ms(reference)).font(.system(size: 11.5)).foregroundStyle(OverviewCaption())
                }
            }
        }
    }

    private var networkHint: String {
        guard let direct = network.direct else { return name }
        return [name, direct.words(L("直连延迟")), L("直连刻度 0–%@ ms", Int(directLimit))].joined(separator: "\n")
    }
}

private struct RuntimeButton: View {
    let model: WindowModel
    @State private var presented = false

    var body: some View {
        let resident = model.stats?.residentBytes ?? 0
        let usage = resident > 0 ? Format.bytes(Double(resident)) : "—"
        let uptime = model.store.activeSinceMs.map { HomeData.uptime(since: $0, now: Date()) }
        Button { presented.toggle() } label: {
            HStack(spacing: 11) {
                if resident > 0 || uptime == nil { Text(L("内存 ") + usage) }
                if let uptime {
                    if resident > 0 { Divider().frame(height: 11) }
                    Text(L("已运行 ") + uptime)
                }
            }
            .fixedSize().frame(minHeight: 30)
            .foregroundStyle(OverviewCaption()).contentShape(Rectangle())
        }
        .buttonStyle(OverviewButtonStyle(presented: presented))
        .fixedSize()
        .help(L("内存和运行时间"))
        .popover(isPresented: $presented) {
            RuntimeDetails(model: model)
        }
    }
}
