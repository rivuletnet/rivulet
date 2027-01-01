import AppKit
import RivuletControl
import SwiftUI

struct FocusMembers: View {
    let model: NodesModel
    @Binding var draft: GroupRevision
    @Binding var choosing: Bool
    @Binding var library: LibraryFilter
    let included: [GroupSource.ID: [String]]
    let compact: Bool
    let short: Bool
    @State private var moving: Int?
    @State private var hovered: GroupRow.ID?
    @State private var translation: CGFloat = 0
    @Environment(\.accessibilityReduceMotion) private var reducedMotion

    private var rowHeight: CGFloat { short ? 49 : 57 }
    private var motion: Animation? { reducedMotion ? nil : .smooth(duration: 0.18) }
    private var current: String? { draft.original.flatMap(model.store.selected) }
    private var padding: CGFloat { compact ? 14 : 21 }
    var body: some View {
        VStack(spacing: 0) {
            columns
            Divider()
            ScrollViewReader { reader in
                ScrollView {
                    LazyVStack(spacing: 0) {
                        ForEach(Array(draft.rows.enumerated()), id: \.element.id) { index, item in
                            row(item, index)
                                .zIndex(moving == index ? 3 : 0)
                                .transition(.opacity)
                        }
                    }.animation(motion, value: draft.rows.map(\.id))
                }
                .onChange(of: draft.rows.map(\.id)) { previous, current in
                    if current.count > previous.count, let new = Set(current).subtracting(previous).first {
                        withAnimation(motion) { reader.scrollTo(new, anchor: .bottom) }
                    }
                }
                .frame(maxHeight: max(rowHeight * 2, CGFloat(draft.rows.count) * rowHeight))
                .overlay {
                    if draft.rows.isEmpty {
                        Label(L("还没有成员"), object: .node).foregroundStyle(.secondary)
                    }
                }
            }
            Divider()
            HStack {
                Button { choosing.toggle() } label: {
                    HStack(spacing: 7) {
                        Image(systemName: choosing ? "sidebar.right" : "plus.circle.fill").font(.system(size: 16))
                        Text(choosing ? L("收起成员库") : L("添加成员")).font(.system(size: 13, weight: .medium))
                    }.foregroundStyle(Theme.accentText).frame(height: 30)
                }.buttonStyle(OverviewButtonStyle())
                .keyboardShortcut("a", modifiers: [.command, .shift])
                Spacer()
                if draft.renamed, draft.manual, let current, let target = draft.initial, target != current {
                    Label(L("改名后可能切换到 ") + NodeName.short(target, sources: model.store.summary.subscriptions),
                          object: .group)
                        .font(.system(size: 12.5)).foregroundStyle(Theme.homeCaption)
                        .lineLimit(1).truncationMode(.middle)
                        .help(L("线路选择按组名保存。当前为「%@」，新组名的默认成员为「%@」。", current, target))
                } else if let old = draft.original, let original = Profile.group(old, in: model.effective) {
                    let before = Set(Profile.members(original))
                    let after = Set(draft.members)
                    if after != before {
                        let add = after.subtracting(before).count
                        let remove = before.subtracting(after).count
                        Text([add > 0 ? L("加入 %@ 个", add) : nil, remove > 0 ? L("移出 %@ 个", remove) : nil].compactMap { $0 }.joined(separator: " · "))
                            .foregroundStyle(.secondary).font(.system(size: 12.5))
                    }
                }
            }.padding(.horizontal, padding).frame(height: short ? 43 : 49)
        }
        .background(Theme.homeCard, in: RoundedRectangle(cornerRadius: 17, style: .continuous))
        .overlay(RoundedRectangle(cornerRadius: 17, style: .continuous).strokeBorder(Theme.line, lineWidth: 0.5))
        .shadow(color: Theme.shadow.opacity(0.035), radius: 6, y: 2)
    }
    private var columns: some View {
        HStack(spacing: 12) {
            Color.clear.frame(width: 18)
            Text(L("成员")).frame(maxWidth: .infinity, alignment: .leading)
            if !compact { Text(L("协议")).frame(width: 180, alignment: .leading) }
            if model.store.runs { Text(L("延迟")).frame(width: 85, alignment: .trailing) }
            if draft.manual { Text(L("默认")).frame(width: compact ? 51 : 95) }
            Color.clear.frame(width: 24)
        }
        .font(.system(size: 12, weight: .medium)).foregroundStyle(Theme.homeCaption)
        .padding(.horizontal, padding).frame(height: short ? 35 : 42)
    }

    private func row(_ row: GroupRow, _ i: Int) -> some View {
        let active = i == moving
        let tag = row.member
        let name = NodeName.short(tag ?? row.source?.name ?? "", sources: model.store.summary.subscriptions)
        return HStack(spacing: 12) {
            grip(row.id, name, i)
            if let tag { member(tag, name) }
            if let source = row.source {
                FocusSource(model: model, draft: $draft, source: source, selected: included[source.id] ?? []) {
                    library = LibraryFilter(scope: .subscription(source.name))
                    choosing = true
                }
            }
            Button { remove(row) } label: {
                Image(systemName: "minus.circle").font(.system(size: 15))
                    .foregroundStyle(hovered == row.id ? Theme.danger : Theme.t4)
                    .frame(width: 24, height: 29).contentShape(Rectangle())
            }.buttonStyle(.plain).help(L("从组中移出 ") + name).accessibilityLabel(L("从组中移出 ") + name)
        }
        .frame(height: rowHeight)
        .padding(.horizontal, padding)
        .background {
            if active { RoundedRectangle(cornerRadius: 10).fill(Theme.homeCard).shadow(color: Theme.shadow.opacity(0.12), radius: 8, y: 2) }
            else if hovered == row.id { Rectangle().fill(Theme.fill.opacity(0.56)) }
        }
        .overlay(alignment: .bottom) {
            if !active && i != draft.rows.count - 1 {
                Rectangle().fill(Theme.line).frame(height: 0.5).padding(.leading, padding + 30)
            }
        }
        .contentShape(Rectangle())
        .onHover { on in if on { hovered = row.id } else if hovered == row.id { hovered = nil } }
        .contextMenu {
            if draft.manual, let tag { Button(L("设为默认成员")) { draft.preferred = tag } }
            Button(L("移至顶部")) { draft.move(row.id, to: 0) }.disabled(i == 0)
            Button(L("上移")) { draft.move(row.id, to: i - 1) }.disabled(i == 0)
            Button(L("下移")) { draft.move(row.id, to: i + 1) }.disabled(i + 1 == draft.rows.count)
            Divider()
            Button(L("从组中移出")) { remove(row) }
        }
        .offset(y: active ? translation : displacement(at: i))
        .animation(active ? nil : motion, value: displacement(at: i))
    }

    private func remove(_ row: GroupRow) {
        switch row {
        case .member(let tag): draft.remove(tag)
        case .source(let source): draft.remove(source)
        }
    }

    @ViewBuilder private func member(_ tag: String, _ name: String) -> some View {
        let kind = model.store.summary.subscriptions.contains(tag) ? L("订阅组") : NodePresentation.subtitle(tag, in: model.store)
        HStack(spacing: 9) {
            VStack(alignment: .leading, spacing: 2) {
                Text(name).font(.system(size: 14, weight: .medium)).lineLimit(1).truncationMode(.middle)
                if compact { Text(kind).foregroundStyle(.secondary).font(.system(size: 11.5)).lineLimit(1) }
            }
            if tag == current {
                Text(L("在用")).font(.system(size: 11, weight: .medium)).foregroundStyle(Theme.accentText)
                    .padding(.horizontal, 6).padding(.vertical, 2)
                    .background(Theme.accent.opacity(0.095), in: Capsule()).fixedSize()
            }
        }.frame(maxWidth: .infinity, alignment: .leading).help(tag)
        if !compact {
            Text(kind).foregroundStyle(.secondary).font(.system(size: 13)).lineLimit(1)
                .frame(width: 180, alignment: .leading)
        }
        if model.store.runs { NodeLatency(result: model.store.latency(tag)).frame(width: 85, alignment: .trailing) }
        if draft.manual {
            let selected = draft.initial == tag
            Button { draft.preferred = tag } label: {
                Image(systemName: selected ? "checkmark.circle.fill" : "circle")
                    .font(.system(size: 16, weight: selected ? .medium : .regular))
                    .foregroundStyle(selected ? Color.accentColor : Color.secondary.opacity(0.46))
                    .frame(width: compact ? 51 : 95, height: 33).contentShape(Rectangle())
            }
            .buttonStyle(.plain).accessibilityLabel(L("设为默认成员，") + name)
            .accessibilityAddTraits(selected ? .isSelected : [])
            .help(selected ? L("默认成员") : L("设为默认成员"))
        }
    }

    private func displacement(at index: Int) -> CGFloat {
        guard let moving else { return 0 }
        let target = moving + Int((translation / rowHeight).rounded())
        if moving < index && index <= target { return -rowHeight }
        if target <= index && index < moving { return rowHeight }
        return 0
    }

    private func grip(_ row: GroupRow.ID, _ name: String, _ i: Int) -> some View {
        Image(systemName: "line.3.horizontal").font(.system(size: 12, weight: .medium)).foregroundStyle(.tertiary)
            .frame(width: 18, height: 32).contentShape(Rectangle())
            .overlay {
                MemberGrip { distance, ended in
                    let clamped = min(max(distance, -CGFloat(i) * rowHeight), CGFloat(draft.rows.count - i - 1) * rowHeight)
                    if ended {
                        withAnimation(motion) {
                            draft.move(row, to: i + Int((clamped / rowHeight).rounded()))
                            moving = nil
                            translation = 0
                        }
                    } else {
                        moving = i
                        translation = clamped
                    }
                }
            }
            .help(L("拖动排序")).accessibilityLabel(L("调整 %@ 的顺序", name))
            .accessibilityAction(named: L("上移")) { draft.move(row, to: i - 1) }
            .accessibilityAction(named: L("下移")) { draft.move(row, to: i + 1) }
    }
}

/// Measure in window coordinates so moving the row never moves the drag origin.
private struct MemberGrip: NSViewRepresentable {
    let move: (CGFloat, Bool) -> Void

    func makeNSView(context: Context) -> Handle { Handle() }
    func updateNSView(_ view: Handle, context: Context) { view.move = move }

    final class Handle: NSView {
        var move: ((CGFloat, Bool) -> Void)?
        private var origin: CGFloat?

        override var mouseDownCanMoveWindow: Bool { false }
        override func acceptsFirstMouse(for event: NSEvent?) -> Bool { true }

        override func resetCursorRects() {
            addCursorRect(bounds, cursor: .openHand)
        }

        override func mouseDown(with event: NSEvent) {
            origin = event.locationInWindow.y
        }

        override func mouseDragged(with event: NSEvent) {
            guard let origin else { return }
            move?(origin - event.locationInWindow.y, false)
        }

        override func mouseUp(with event: NSEvent) {
            guard let origin else { return }
            self.origin = nil
            move?(origin - event.locationInWindow.y, true)
        }
    }
}

private struct FocusSource: View {
    let model: NodesModel
    @Binding var draft: GroupRevision
    let source: GroupSource
    let selected: [String]
    let choose: () -> Void
    @State private var filters = false

    var body: some View {
        VStack(alignment: .leading, spacing: 2) {
            Text(source.name).font(.system(size: 14, weight: .medium)).lineLimit(1)
            Text(L("订阅 · ") + (selected.isEmpty ? L("没有匹配的节点") : selected.prefix(4).joined(separator: L("、"))))
                .lineLimit(1).foregroundStyle(.secondary).font(.system(size: 11.5))
        }
        Spacer(minLength: 0)
        Text("\(selected.count) / \(model.store.members(source.name).count)").monospacedDigit().foregroundStyle(.secondary).fixedSize()
        Button(L("选节点"), action: choose).buttonStyle(.borderless).fixedSize()
            .help(L("在成员库中勾选 %@ 的节点", source.name))
        Button { filters = true } label: {
            Image(systemName: "line.3.horizontal.decrease.circle").font(.system(size: 15)).frame(width: 19)
        }
        .buttonStyle(.plain).foregroundStyle(.secondary)
        .help(L("按名称筛选组内订阅")).accessibilityLabel(L("编辑订阅筛选规则"))
        .popover(isPresented: $filters) {
            VStack(alignment: .leading, spacing: 10) {
                SourceFilters(model: model, draft: $draft, source: source)
            }
            .frame(width: 350).padding(18)
        }
    }
}
