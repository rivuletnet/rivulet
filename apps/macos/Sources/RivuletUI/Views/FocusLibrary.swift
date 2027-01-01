import AppKit
import RivuletControl
import SwiftUI

struct FocusPicker: View {
    let model: NodesModel
    @Binding var draft: GroupRevision
    @Binding var filter: LibraryFilter
    let included: [GroupSource.ID: [String]]
    let done: () -> Void

    @State private var index = LibraryIndex()
    @State private var anchor: (id: String, selected: Bool)?
    @State private var issue: String?
    @State private var collapsed: Set<LibraryFilter.Scope> = []

    var body: some View {
        let shown = index.matches(filter)
        VStack(spacing: 0) {
            HStack(spacing: 10) {
                Text(L("成员库")).font(.system(size: 15, weight: .semibold)).fixedSize()
                Spacer(minLength: 3)
                scopeMenu
                Button(action: done) {
                    Image(systemName: "xmark.circle.fill")
                        .symbolRenderingMode(.hierarchical).foregroundStyle(.secondary)
                        .font(.system(size: 16)).frame(width: 22, height: 24)
                }
                .buttonStyle(.plain).keyboardShortcut(.cancelAction).accessibilityLabel(L("收起成员库")).help(L("收起成员库"))
            }
            .padding(.top, 18).padding(.bottom, 11).padding(.horizontal, 17)
            SearchField(text: $filter.query, prompt: L("搜索名称或协议"), findShortcut: true)
                .padding(.horizontal, 16).padding(.bottom, 9)
            ScrollView {
                LazyVStack(spacing: 0, pinnedViews: [.sectionHeaders]) {
                    ForEach(shown) { group in
                        section(group)
                    }
                }
                .padding(.bottom, 10)
            }
            .id(filter)
            .overlay {
                if shown.isEmpty {
                    Text(filter.query.isEmpty ? L("没有可用成员") : L("没有匹配的成员")).foregroundStyle(.secondary)
                }
            }
            if let issue {
                Divider()
                Label(issue, systemImage: "exclamationmark.circle")
                    .font(.callout).foregroundStyle(Theme.danger)
                    .frame(maxWidth: .infinity, alignment: .leading).padding(13)
            }
        }
        .onChange(of: filter) { _, value in
            anchor = nil
            issue = nil
            if let scope = value.scope { collapsed.remove(scope) }
        }
        .onChange(of: draft) { _, _ in issue = nil }
        .onChange(of: model.effective, initial: true) { _, _ in refresh() }
        .onChange(of: model.store.runtime?.groups.mapValues(\.members)) { _, _ in refresh() }
        .onChange(of: model.store.runtime?.subscriptions) { _, _ in refresh() }
    }

    private func refresh() {
        index = LibraryIndex(model, draft: draft)
        if let scope = filter.scope, !index.sections.contains(where: { $0.id == scope }) { filter.scope = nil }
        anchor = nil
    }

    private var scopeMenu: some View {
        Menu {
            Picker(L("来源"), selection: $filter.scope) {
                Text(L("全部来源")).tag(LibraryFilter.Scope?.none)
                ForEach(index.sections) { group in
                    Text(group.id.title + "  \(group.entries.count)").tag(Optional(group.id))
                }
            }.pickerStyle(.inline).labelsHidden()
        } label: {
            HStack(spacing: 4) {
                Text(filter.scope?.title ?? L("全部来源")).lineLimit(1).truncationMode(.middle)
                Image(systemName: "chevron.down").font(.system(size: 9, weight: .semibold))
            }.foregroundStyle(filter.scope == nil ? Theme.homeCaption : Theme.accentText)
        }
        .menuStyle(.button).menuIndicator(.hidden).buttonStyle(.plain)
        .fixedSize(horizontal: false, vertical: true)
        .frame(maxWidth: 158, alignment: .trailing)
        .accessibilityLabel(L("选择成员来源"))
    }

    private func section(_ group: LibraryIndex.Section) -> some View {
        let withLatency = group.entries.contains { model.store.latency($0.id) != nil }
        let selected: Set<String>
        switch group.id {
        case .subscription(let name): selected = included.taken(of: name)
        default: selected = Set(draft.members)
        }
        let count = group.entries.count { selected.contains($0.name) }
        let all = count == group.entries.count
        let canFold = filter.scope == nil && filter.query.isEmpty
        let folded = canFold && collapsed.contains(group.id)
        return Section {
            ForEach(folded ? [] : group.entries) { item in
                let checked = selected.contains(item.name)
                LibraryRow(entry: item, checked: checked, store: model.store, latencyColumn: withLatency) {
                    toggle(item, in: group, selected: !checked)
                }
            }
        } header: {
            HStack(spacing: 6) {
                Button {
                    if folded { collapsed.remove(group.id) } else { collapsed.insert(group.id) }
                    anchor = nil
                } label: {
                    HStack(spacing: 6) {
                        if canFold {
                            Image(systemName: "chevron.right").font(.system(size: 9, weight: .semibold))
                                .rotationEffect(.degrees(folded ? 0 : 90))
                                .foregroundStyle(.secondary)
                        }
                        Text(group.id.title).fontWeight(.semibold).lineLimit(1).truncationMode(.middle)
                        Text("\(count)/\(group.entries.count)").monospacedDigit().foregroundStyle(.secondary)
                        Spacer(minLength: 2)
                    }.contentShape(Rectangle())
                }
                .buttonStyle(.plain).allowsHitTesting(canFold)
                .accessibilityValue(L("%@ 项已选，共 %@ 项", count, group.entries.count))
                if group.entries.count > 1 && !folded {
                    Button {
                        anchor = nil
                        apply(group.entries.map(\.name), in: group.id, selected: !all)
                    } label: {
                        Text(all ? L("取消全选") : (filter.query.isEmpty ? L("全选") : L("全选匹配")))
                            .frame(minWidth: 58, minHeight: 28, alignment: .trailing).contentShape(Rectangle())
                    }
                    .buttonStyle(.plain).foregroundStyle(Theme.accentText).fixedSize()
                    .accessibilityLabel(L("%@，%@当前 %@ 项", group.id.title, all ? L("取消选择") : L("选择"), group.entries.count))
                }
            }
            .font(.system(size: 11.5, weight: .medium)).foregroundStyle(Theme.homeCaption)
            .padding(.horizontal, 18).frame(height: 33)
            .background(Theme.raised)
            .overlay(alignment: .top) { if group.id != index.sections.first?.id { Divider().padding(.horizontal, 16) } }
        }
    }

    private func toggle(_ item: LibraryIndex.Entry, in group: LibraryIndex.Section, selected: Bool) {
        if NSApp.currentEvent?.modifierFlags.contains(.shift) == true, let anchor,
           let a = group.entries.firstIndex(where: { $0.id == anchor.id }),
           let b = group.entries.firstIndex(where: { $0.id == item.id }) {
            apply(group.entries[min(a, b)...max(a, b)].map(\.name), in: group.id, selected: anchor.selected)
        } else {
            anchor = (item.id, selected)
            apply([item.name], in: group.id, selected: selected)
        }
    }

    private func apply(_ names: [String], in scope: LibraryFilter.Scope, selected: Bool) {
        issue = index.choose(names, in: scope, selected: selected, draft: &draft)
    }
}

private struct LibraryRow: View {
    let entry: LibraryIndex.Entry
    let checked: Bool
    let store: KernelStore
    let latencyColumn: Bool
    let toggle: () -> Void
    @Environment(\.accessibilityReduceMotion) private var reducedMotion
    @State private var hovered = false

    private var checkmark: some View {
        Image(systemName: checked ? "checkmark.circle.fill" : "circle")
            .foregroundStyle(checked ? Color.accentColor : Color.secondary.opacity(0.36))
            .font(.system(size: 15, weight: .regular)).frame(width: 17)
            .contentTransition(.opacity)
            .animation(reducedMotion ? nil : .easeOut(duration: 0.13), value: checked)
    }

    private var row: some View {
        HStack(spacing: 9) {
            checkmark
            Text(entry.name).font(.system(size: 13))
                .frame(maxWidth: .infinity, alignment: .leading)
            Text(entry.searchDetail).font(.system(size: 11.5)).foregroundStyle(.secondary)
                .minimumScaleFactor(0.90).frame(maxWidth: latencyColumn ? 82 : 94, alignment: .trailing)
            if latencyColumn {
                NodeLatency(result: store.latency(entry.id)).frame(width: 62, alignment: .trailing)
            }
        }
        .lineLimit(1).truncationMode(.middle)
        .padding(.horizontal, 10).frame(height: 36)
        .contentShape(Rectangle())
        .background(hovered ? Theme.fill : Color.clear, in: RoundedRectangle(cornerRadius: 8))
    }

    var body: some View {
        let hint = entry.id + " · " + entry.detail + L("（按住 Shift 连选）")
        let title = entry.name + L("，") + entry.detail
        return Button(action: toggle) { row }
            .buttonStyle(.plain)
            .padding(.horizontal, 7)
            .onHover { over in hovered = over }
            .help(Text(hint))
            .accessibilityLabel(Text(title))
            .accessibilityValue(Text(checked ? L("已选") : L("未选")))
            .accessibilityAddTraits(checked ? .isSelected : [])
    }
}
