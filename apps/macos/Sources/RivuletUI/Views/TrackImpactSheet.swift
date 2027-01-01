import RivuletControl
import SwiftUI

package struct TrackImpactSheet: View {
    let store: KernelStore
    let frame: ConnectionTimeline.Frame
    let anchor: FlowRow
    let bounds: Range<UInt64>
    @Environment(\.dismiss) private var dismiss
    @State private var group: String?
    @State private var destination: String?

    package init(store: KernelStore, frame: ConnectionTimeline.Frame, anchor: FlowRow, bounds: Range<UInt64>) {
        self.store = store
        self.frame = frame
        self.anchor = anchor
        self.bounds = bounds
    }

    private var candidates: [String] {
        let tags: [String]
        if let group {
            guard store.isManual(group) else { return [] }
            tags = store.members(group)
        } else {
            tags = store.rerouteTargets
        }
        return tags.filter {
            $0 != anchor.outbound && store.group($0) == nil && store.role($0) != .group && store.role($0) != .block
        }
    }

    package var body: some View {
        let choices = candidates
        let target = destination.flatMap { choices.contains($0) ? $0 : nil } ?? choices.first
        let impact = TrackImpact(rows: frame.rows, bounds: bounds, anchor: anchor, group: group, destination: target)
        VStack(alignment: .leading, spacing: 14) {
            HStack {
                Text(L("改道预览")).font(.system(size: 17, weight: .semibold))
                Spacer()
                Text(TimelineRows.range(bounds)).monospacedDigit().foregroundStyle(Theme.t2)
                if frame.incomplete { Text(L("部分记录")).foregroundStyle(Theme.reject) }
            }
            HStack(spacing: 10) {
                if anchor.selectors.isEmpty {
                    Text(anchor.host).fontWeight(.medium).help(anchor.host)
                } else {
                    Picker(L("匹配范围"), selection: $group) {
                        if !anchor.host.isEmpty { Text(L("仅 %@", anchor.host)).tag(nil as String?) }
                        ForEach(anchor.selectors, id: \.group) { choice in
                            Text(L("整个组 · ") + choice.group).tag(Optional(choice.group))
                        }
                    }.labelsHidden()
                }
                Image(systemName: "arrow.right").foregroundStyle(Theme.t3)
                if let target {
                    Picker(L("假设出口"), selection: Binding(get: { target }, set: { destination = $0 })) {
                        ForEach(choices, id: \.self) { tag in
                            Text(store.outboundName(tag)).tag(tag)
                        }
                    }.labelsHidden()
                } else {
                    Text(L("仅查看匹配范围")).foregroundStyle(Theme.t2)
                }
            }.lineLimit(1).truncationMode(.middle)
            HStack(spacing: 30) {
                metric(L("匹配的新建连接"), impact.matches)
                if target != nil { metric(L("出口会变化"), impact.different) }
                metric(target == nil ? L("匹配来源") : L("涉及来源"), impact.sources)
            }
            VStack(spacing: 0) {
                HStack(spacing: 12) {
                    Text(L("来源")).frame(width: 138, alignment: .leading)
                    Text(L("目标")).frame(maxWidth: .infinity, alignment: .leading)
                    Text(L("原出口")).frame(width: 115, alignment: .leading)
                    Text(target == nil ? L("匹配") : L("变化 / 匹配")).frame(width: 76, alignment: .trailing)
                }.padding(12).font(.system(size: 11.5)).foregroundStyle(Theme.t2)
                Divider()
                ScrollView {
                    LazyVStack(spacing: 0) {
                        ForEach(impact.entries) { item in
                            entry(item, comparing: target != nil)
                        }
                    }
                }.id(group)
                .overlay {
                    if impact.entries.isEmpty { Text(L("这段时间没有匹配的新建连接")).foregroundStyle(Theme.t2) }
                }
            }
            .background(Theme.homeCard, in: RoundedRectangle(cornerRadius: 11))
            HStack {
                Text(L("仅按留存记录试算，不修改规则或已有连接")).font(.system(size: 12)).foregroundStyle(Theme.t2)
                Spacer()
                Button(L("完成")) { dismiss() }.keyboardShortcut(.defaultAction)
            }
        }.padding(20).frame(width: 606, height: 440)
        .onExitCommand { dismiss() }
        .onAppear { if anchor.host.isEmpty { group = anchor.selectors.first?.group } }
    }

    private func metric(_ label: String, _ value: Int) -> some View {
        VStack(alignment: .leading, spacing: 2) {
            Text(label).foregroundStyle(Theme.t2).font(.system(size: 12))
            Text(String(value)).font(.system(size: 20, weight: .medium)).monospacedDigit()
        }
    }

    private func entry(_ item: TrackImpact.Entry, comparing: Bool) -> some View {
        let row = item.row
        let app = row.origin.map { InsightConnections.name($0, appName: { AppIdentities.shared.identity($0)?.name }) }
            ?? row.app ?? L("未知进程")
        return HStack(spacing: 12) {
            HStack(spacing: 7) {
                OriginIcon(origin: row.origin, name: app, size: 19)
                Text(app).help(app)
            }.frame(width: 138, alignment: .leading)
            Text(row.host).frame(maxWidth: .infinity, alignment: .leading).help(row.host)
            Text(row.outbound).frame(width: 115, alignment: .leading).help(row.outbound)
            Text(comparing ? "\(item.different) / \(item.count)" : String(item.count))
                .monospacedDigit().frame(width: 76, alignment: .trailing)
                .foregroundStyle(item.different > 0 ? Theme.accent : Theme.t2)
        }
        .font(.system(size: 12.5)).lineLimit(1).truncationMode(.middle)
        .frame(height: 37).padding(.horizontal, 12)
    }
}
