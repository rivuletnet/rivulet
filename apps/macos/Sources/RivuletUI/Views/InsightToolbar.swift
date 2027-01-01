import RivuletControl
import SwiftUI

/// The page's name, the way back and what the page is narrowed to.
struct InsightTitle: View {
    let window: WindowModel
    /// What the bar's other items leave.
    let room: CGFloat

    private struct Condition: Identifiable {
        let id: String
        let title: String
        var point: LinkPoint?
        var problem: InsightProblem?
        let remove: () -> Void
    }

    private var conditions: [Condition] {
        if window.insightMode == .discoveries {
            guard let problem = window.discovery.selected else { return [] }
            return [Condition(id: "problem", title: words(problem).start(Date()), problem: problem) { window.discovery.select(nil) }]
        }
        let links = window.links
        let evidence = links.evidenceTitle.map { title in Condition(id: "evidence", title: title) { links.leaveEvidence() } }
        return [evidence].compactMap { $0 } + links.filters.map { point in
            Condition(id: "\(point.id)", title: point.title, point: point) { links.toggle(point) }
        }
    }

    /// The least the title takes before its names are cut short.
    static func taken(_ window: WindowModel) -> CGFloat {
        let back: CGFloat = window.cameFromDiscovery && window.insightMode == .links ? 74 : 0
        return back + 48 + (window.links.evidenceTitle == nil ? 0 : 90) + 90 * CGFloat(max(1, window.links.filters.count))
    }

    private func words(_ problem: InsightProblem) -> ProblemWords { window.store.words(problem) }

    var body: some View {
        let conditions = conditions
        let back = window.cameFromDiscovery && window.insightMode == .links
        // With no room for a word beside the icon, the icon alone says it.
        let each = (room - 48 - (back ? 74 : 0)) / CGFloat(max(1, conditions.count)) - 6
        HStack(spacing: 6) {
            if back {
                Button { window.returnToDiscovery() } label: {
                    HStack(spacing: 3) {
                        Image(systemName: "chevron.backward").font(.system(size: 11, weight: .semibold))
                        Text(InsightMode.discoveries.title).font(.system(size: 13, weight: .medium))
                    }.padding(.leading, 9).padding(.trailing, 12).frame(height: 29).contentShape(Rectangle())
                }.buttonStyle(.plain).workspaceGlass(Capsule(), interactive: true).help(L("回到%@", InsightMode.discoveries.title))
            }
            Text(window.insightMode.title).font(.system(size: 15, weight: .semibold)).fixedSize().padding(.horizontal, 4)
                .accessibilityAddTraits(.isHeader)
            ForEach(conditions) { condition in
                HStack(spacing: 6) {
                    if let point = condition.point { LinkIdentity(point: point, size: 17) }
                    if let problem = condition.problem { ProblemMark(words: words(problem), size: 11) }
                    if each >= 84 || condition.point == nil {
                        Text(condition.title).truncationMode(.middle).frame(maxWidth: max(40, min(190, each - 58)), alignment: .leading).fixedSize(horizontal: true, vertical: false)
                    }
                    Button(action: condition.remove) {
                        Image(systemName: "xmark").font(.system(size: 9, weight: .bold)).foregroundStyle(Theme.t3).frame(width: 16, height: 22).contentShape(Rectangle())
                    }.buttonStyle(.plain).help(L("移除 ") + condition.title).accessibilityLabel(L("移除 ") + condition.title)
                }
                .font(.system(size: 12.5, weight: .medium)).lineLimit(1).padding(.leading, 8).padding(.trailing, 4).frame(height: 26)
                .background(Theme.accent.opacity(0.15), in: RoundedRectangle(cornerRadius: 7, style: .continuous))
                .help(condition.title)
                .contextMenu {
                    if let point = condition.point {
                        LinkPinButton(state: window.links, points: [point])
                        Button(L("拷贝名称"), systemImage: "doc.on.doc") { copy([point.title]) }
                    }
                }
            }
        }
    }
}

/// Which network's traffic and problems 发现 shows.
struct DiscoveryNetworkMenu: View {
    let window: WindowModel
    @Bindable var report: DiscoveryReport

    var body: some View {
        let store = window.store
        let current = store.info?.network?.id
        let others = store.networks.keys.filter { $0 != current }.sorted { (store.networkName($0) ?? $0) < (store.networkName($1) ?? $1) }
        let title = report.network.map { store.networkName($0) ?? TextTable.text(.word, "scope.local_network") } ?? L("全部网络")
        Menu {
            Picker(TextTable.text(.objectKind, "network"), selection: $report.network) {
                Text(L("全部网络")).tag(String?.none)
                ForEach([current].compactMap { $0 } + others, id: \.self) { id in Text(store.networkName(id) ?? id).tag(String?.some(id)) }
            }.pickerStyle(.inline).labelsHidden()
        } label: {
            HStack(spacing: 5) {
                Text(title).lineLimit(1).truncationMode(.middle).frame(maxWidth: 130)
                Image(systemName: "chevron.down").font(.system(size: 9, weight: .semibold))
            }.font(.system(size: 13, weight: .medium)).foregroundStyle(Theme.t2).fixedSize()
        }.menuStyle(.button).buttonStyle(.plain).menuIndicator(.hidden).help(title)
    }
}

/// Tests one destination step by step, over whatever page asked.
package struct ExamineSheet: View {
    let window: WindowModel

    package init(window: WindowModel) { self.window = window }

    package var body: some View { SheetFrame { DiagnosePage(model: window.diagnose) } }
}

/// The records of a time to hand to someone else, with the names in them hidden or kept.
struct ReportSheet: View {
    let store: KernelStore

    var body: some View { SheetFrame { StatisticsReport(store: store) } }
}

private struct SheetFrame<Content: View>: View {
    @ViewBuilder let content: () -> Content
    @Environment(\.dismiss) private var dismiss

    var body: some View {
        VStack(spacing: 0) {
            content()
            Divider()
            HStack {
                Spacer()
                Button(L("完成")) { dismiss() }.keyboardShortcut(.cancelAction)
            }.padding(.horizontal, 20).padding(.vertical, 12)
        }.frame(width: 620, height: 500)
    }
}
